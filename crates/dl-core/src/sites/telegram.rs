//! Public Telegram posts through the t.me web embed. No account, MTProto or
//! Bot API: only media that Telegram itself publishes to anonymous web viewers
//! (photos and videos within the web size limit) of public channels/groups.
//! Signed CDN URLs stay in private sources; only telesco.pe/cdn-telegram.org
//! HTTPS media is accepted.
use super::*;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Post {
    channel: String,
    message: u64,
    single: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Kind {
    Photo,
    Video,
}
#[derive(Debug, PartialEq, Eq)]
struct Item {
    kind: Kind,
    url: String,
    message: Option<u64>,
}
#[derive(Debug, Default, PartialEq, Eq)]
struct Page {
    items: Vec<Item>,
    /// Media the web embed does not publish (too large, documents, audio).
    unavailable: usize,
    error: bool,
}

pub(super) fn post(url: &Url) -> Result<Post, Fault> {
    let unsupported = |message: &str| site_fault("URL_UNSUPPORTED", Site::Telegram, message);
    let parts: Vec<&str> = url.path().trim_matches('/').split('/').collect();
    let parts = match parts.as_slice() {
        ["s", rest @ ..] => rest.to_vec(),
        ["c", ..] => {
            return Err(unsupported(
                "Private chat links (t.me/c/…) need a Telegram login, which is not supported; only public posts work",
            ));
        }
        rest => rest.to_vec(),
    };
    let [channel, message] = parts.as_slice() else {
        return Err(unsupported(
            "Expected a public post link like https://t.me/channel/123",
        ));
    };
    let valid_channel = (4..=32).contains(&channel.len())
        && channel
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && channel.as_bytes()[0].is_ascii_alphabetic();
    let message = message
        .parse::<u64>()
        .ok()
        .filter(|m| (1..1u64 << 40).contains(m));
    match (valid_channel, message) {
        (true, Some(message)) => Ok(Post {
            channel: channel.to_string(),
            message,
            single: url.query_pairs().any(|(k, _)| k == "single"),
        }),
        _ => Err(unsupported(
            "Expected a public post link like https://t.me/channel/123",
        )),
    }
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let key = format!(" {name}=\"");
    let start = tag.find(&key)? + key.len();
    let end = tag[start..].find('"')?;
    Some(&tag[start..start + end])
}
fn decode(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}
fn background_url(style: &str) -> Option<String> {
    let start = style.find("background-image:url('")? + "background-image:url('".len();
    let end = style[start..].find("')")?;
    Some(decode(&style[start..start + end]))
}
fn href_message(tag: &str) -> Option<u64> {
    let href = attribute(tag, "href")?;
    let path = href.split(['?', '#']).next()?;
    path.rsplit('/').next()?.parse().ok()
}
fn has_class(tag: &str, class: &str) -> bool {
    attribute(tag, "class").is_some_and(|c| c.split_whitespace().any(|x| x == class))
}

/// Parse media anchors of one embed page in document order.
fn parse(html: &str) -> Page {
    let mut page = Page {
        error: html.contains("tgme_widget_message_error"),
        ..Default::default()
    };
    let mut rest = html;
    while let Some(start) = rest.find("<a ") {
        let Some(tag_end) = rest[start..].find('>') else {
            break;
        };
        let tag = &rest[start..start + tag_end + 1];
        let body_start = start + tag_end + 1;
        let body_end = rest[body_start..]
            .find("</a>")
            .map_or(rest.len(), |e| body_start + e);
        let body = &rest[body_start..body_end];
        let message = href_message(tag);
        if has_class(tag, "tgme_widget_message_photo_wrap") {
            match attribute(tag, "style").and_then(background_url) {
                Some(url) => page.items.push(Item {
                    kind: Kind::Photo,
                    url,
                    message,
                }),
                None => page.unavailable += 1,
            }
        } else if has_class(tag, "tgme_widget_message_video_player")
            || has_class(tag, "tgme_widget_message_roundvideo_player")
        {
            let video = body
                .find("<video ")
                .and_then(|i| attribute(&body[i..], "src"))
                .filter(|src| !src.is_empty());
            match video {
                Some(url) => page.items.push(Item {
                    kind: Kind::Video,
                    url: decode(url),
                    message,
                }),
                None => page.unavailable += 1,
            }
        } else if has_class(tag, "tgme_widget_message_document_wrap")
            || has_class(tag, "tgme_widget_message_voice_player")
        {
            page.unavailable += 1;
        }
        rest = &rest[body_end.min(rest.len())..];
    }
    // Documents and audio are usually <div>s, not anchors.
    page.unavailable += html
        .matches("class=\"tgme_widget_message_document_wrap")
        .count()
        + html
            .matches("class=\"tgme_widget_message_audio_wrap")
            .count();
    page
}

fn media_host(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| {
        let host = u.host_str().unwrap_or("");
        u.scheme() == "https"
            && u.port().is_none()
            && u.username().is_empty()
            && (within(host, "telesco.pe") || within(host, "cdn-telegram.org"))
    })
}

pub(super) async fn resolve(
    client: &MetadataClient,
    url: Url,
    cancel: &CancellationToken,
) -> Result<Resolved, Fault> {
    let post = post(&url)?;
    let embed = Url::parse(&format!(
        "https://t.me/{}/{}?embed=1&mode=tme{}",
        post.channel,
        post.message,
        if post.single { "&single" } else { "" }
    ))
    .expect("validated channel/message");
    let (_, html) = client.get(&embed, cancel).await?;
    resolved(&post, &parse(&html))
}

fn resolved(post: &Post, page: &Page) -> Result<Resolved, Fault> {
    if page.error {
        return Err(site_fault(
            "CONTENT_UNAVAILABLE",
            Site::Telegram,
            "Post not found, deleted, or its channel/group is private",
        ));
    }
    let items: Vec<&Item> = page
        .items
        .iter()
        .filter(|item| !post.single || item.message.is_none_or(|m| m == post.message))
        .collect();
    if items.is_empty() {
        return Err(site_fault(
            "NO_MEDIA",
            Site::Telegram,
            if page.unavailable > 0 {
                "Telegram's public web view does not publish this media (too large, a document or audio); a Telegram login would be required, which is not supported"
            } else {
                "This post has no photo or video"
            },
        ));
    }
    let base = format!("{}_{}", post.channel, post.message);
    let mut resolved = Resolved::new(base.clone());
    for (n, item) in items.iter().enumerate() {
        if !media_host(&item.url) {
            return Err(site_fault(
                "SITE_CHANGED",
                Site::Telegram,
                "Media URL is not on Telegram's CDN; refusing it",
            ));
        }
        let ext = match item.kind {
            Kind::Video => "mp4",
            Kind::Photo => image_ext(&item.url),
        };
        let name = if items.len() == 1 {
            format!("{base}.{ext}")
        } else {
            format!("{base}_{}.{ext}", n + 1)
        };
        resolved
            .assets
            .push(asset(&item.url, name, "https://t.me/")?);
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }
    #[test]
    fn public_post_links() {
        assert_eq!(
            post(&url("https://t.me/telegram/459")).unwrap(),
            Post {
                channel: "telegram".into(),
                message: 459,
                single: false
            }
        );
        assert_eq!(
            post(&url("https://t.me/s/durov/373?single")).unwrap(),
            Post {
                channel: "durov".into(),
                message: 373,
                single: true
            }
        );
        for bad in [
            "https://t.me/c/123/4",
            "https://t.me/telegram",
            "https://t.me/telegram/abc",
            "https://t.me/../459",
            "https://t.me/a/1",
            "https://t.me/telegram/459/1",
        ] {
            assert_eq!(
                post(&url(bad)).unwrap_err().code,
                "URL_UNSUPPORTED",
                "{bad}"
            );
        }
    }
    // Synthetic markup mirroring the embed structure (no real tokens/content).
    const VIDEO: &str = r#"<div class="tgme_widget_message">
<a class="tgme_widget_message_video_player js-message_video_player" href="https://t.me/chan_x/7"><i class="tgme_widget_message_video_thumb" style="background-image:url('https://cdn1.telesco.pe/file/thumb')"></i>
<div class="tgme_widget_message_video_wrap"><video src="https://cdn1.telesco.pe/file/v.mp4?token=a&amp;b=c" class="tgme_widget_message_video"></video></div></a>
<div class="tgme_widget_message_text">hello</div></div>"#;
    const ALBUM: &str = r#"<div class="tgme_widget_message_grouped_layer">
<a class="tgme_widget_message_photo_wrap grouped_media_wrap" href="https://t.me/chan_x/10?single" style="width:1px;background-image:url('https://cdn4.telesco.pe/file/p1')"></a>
<a class="tgme_widget_message_video_player grouped_media_wrap" href="https://t.me/chan_x/11?single"><div class="tgme_widget_message_video_wrap"><video src="https://cdn4.telesco.pe/file/v2.mp4?token=t" class="x"></video></div></a>
<a class="tgme_widget_message_video_player grouped_media_wrap" href="https://t.me/chan_x/12?single"><div class="message_media_not_supported">Media is too big</div></a>
</div><a class="tgme_widget_message_owner_name" href="https://t.me/chan_x">x</a>"#;
    #[test]
    fn parses_video_and_album_items() {
        let page = parse(VIDEO);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].kind, Kind::Video);
        assert_eq!(
            page.items[0].url,
            "https://cdn1.telesco.pe/file/v.mp4?token=a&b=c"
        );
        assert_eq!(page.items[0].message, Some(7));
        let album = parse(ALBUM);
        assert_eq!(album.items.len(), 2);
        assert_eq!(album.unavailable, 1);
        assert_eq!(album.items[0].kind, Kind::Photo);
        assert_eq!(album.items[1].message, Some(11));
    }
    #[test]
    fn album_selection_names_and_errors() {
        let all = resolved(
            &post(&url("https://t.me/chan_x/10")).unwrap(),
            &parse(ALBUM),
        )
        .unwrap();
        let names: Vec<_> = all.assets.iter().map(|a| a.name.clone().unwrap()).collect();
        assert_eq!(names, ["chan_x_10_1.jpg", "chan_x_10_2.mp4"]);
        let one = resolved(
            &post(&url("https://t.me/chan_x/11?single")).unwrap(),
            &parse(ALBUM),
        )
        .unwrap();
        assert_eq!(one.assets.len(), 1);
        assert_eq!(one.assets[0].name.as_deref(), Some("chan_x_11.mp4"));
        let too_big = resolved(
            &post(&url("https://t.me/chan_x/12?single")).unwrap(),
            &parse(ALBUM),
        );
        assert_eq!(too_big.unwrap_err().code, "NO_MEDIA");
        let error = Page {
            error: true,
            ..Default::default()
        };
        let p = post(&url("https://t.me/chan_x/1")).unwrap();
        assert_eq!(
            resolved(&p, &error).unwrap_err().code,
            "CONTENT_UNAVAILABLE"
        );
        let foreign = parse(&VIDEO.replace("cdn1.telesco.pe", "evil.example"));
        assert_eq!(
            resolved(&post(&url("https://t.me/chan_x/7")).unwrap(), &foreign)
                .unwrap_err()
                .code,
            "SITE_CHANGED"
        );
    }
}
