use super::*;

fn ident(url: &Url) -> Option<String> {
    url.query_pairs()
        .find(|(k, _)| k == "modal_id")
        .map(|(_, v)| v.into_owned())
        .or_else(|| {
            let p: Vec<_> = url.path_segments()?.collect();
            p.windows(2)
                .find(|p| matches!(p[0], "video" | "note" | "slides"))
                .map(|p| p[1].to_owned())
        })
        .filter(|v| !v.is_empty() && v.len() <= 24 && v.bytes().all(|c| c.is_ascii_digit()))
}
fn item_from_page(page: &str) -> Result<Value, Fault> {
    let state = json_page::assignment(page, "window._ROUTER_DATA", Site::Douyin)?;
    let loaders = state
        .get("loaderData")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            site_fault(
                "SITE_CHANGED",
                Site::Douyin,
                "Missing share-page loader data",
            )
        })?;
    for loader in loaders.values() {
        if let Some(response) = loader.get("videoInfoRes") {
            return response.pointer("/item_list/0").cloned().ok_or_else(|| {
                site_fault(
                    "CONTENT_UNAVAILABLE",
                    Site::Douyin,
                    "Share page returned no selected work; it may be private or removed",
                )
            });
        }
    }
    Err(site_fault(
        "SITE_CHANGED",
        Site::Douyin,
        "Anonymous share bootstrap did not expose video metadata",
    ))
}
pub(super) async fn resolve(
    client: &MetadataClient,
    mut url: Url,
    cancel: &CancellationToken,
) -> Result<Resolved, Fault> {
    if ident(&url).is_none() && url.host_str() == Some("v.douyin.com") {
        url = client.get(&url, cancel).await?.0;
    }
    let id = ident(&url).ok_or_else(|| {
        site_fault(
            "URL_UNSUPPORTED",
            Site::Douyin,
            "Expected a video/note/slides URL, modal_id, or a public v.douyin.com share link",
        )
    })?;
    let desktop_url = Url::parse(&format!("https://www.douyin.com/jingxuan?modal_id={id}"))
        .expect("fixed desktop URL");
    // A saved session can be an anonymous guest-cookie bootstrap, not a login.
    // Its desktop SSR advertises real dimensions and separate progressive/DASH
    // layouts. Prefer it when available; an expired guest session must not
    // prevent the independent anonymous mobile-share path from working.
    let desktop_error = if session::has_cookie(&client.jar, &desktop_url) {
        match desktop(client, &id, cancel).await {
            Ok(result) => return Ok(result),
            Err(error)
                if matches!(
                    error.code.as_str(),
                    "CANCELLED" | "RATE_LIMITED" | "COOKIE_SCOPE"
                ) =>
            {
                return Err(error);
            }
            Err(error) => Some(error),
        }
    } else {
        None
    };
    let page = Url::parse(&format!("https://www.iesdouyin.com/share/video/{id}/"))
        .expect("fixed share URL");
    // Anonymous share-page bootstrap, not an account or login bypass. The server's
    // ttwid is retained by the ephemeral jar; no old browser cookies are read.
    client
        .jar
        .add_cookie_str("gfkadpd=1243,16720; Path=/; Secure", &page);
    let mut item = None;
    for attempt in 0..3 {
        let (_, html) = client.get(&page, cancel).await?;
        match item_from_page(&html) {
            Ok(value) => {
                item = Some(value);
                break;
            }
            Err(e) if e.code == "SITE_CHANGED" && attempt < 2 => continue,
            Err(e) if matches!(e.code.as_str(), "SITE_CHANGED" | "CONTENT_UNAVAILABLE") => break,
            Err(e) => return Err(e),
        }
    }
    let Some(item) = item else {
        return match desktop_error {
            Some(error) => Err(error),
            None => desktop(client, &id, cancel).await,
        };
    };
    if text(&item, "aweme_id").is_some_and(|actual| actual != id) {
        return Err(site_fault(
            "SOURCE_CHANGED",
            Site::Douyin,
            "Share page returned a different work",
        ));
    }
    let mut result = parse_item(&item, &id)?;
    if result.assets.is_empty() {
        let video = &item["video"];
        if let Some(uri) = video.pointer("/play_addr/uri").and_then(Value::as_str) {
            if uri.len() > 512 {
                return Err(site_fault(
                    "SITE_CHANGED",
                    Site::Douyin,
                    "Invalid video identifier",
                ));
            }
            let transport = http::client()?;
            for ratio in ["540p", "720p", "1080p", "default"] {
                let mut play =
                    Url::parse("https://aweme.snssdk.com/aweme/v1/play/").expect("fixed play URL");
                play.query_pairs_mut()
                    .append_pair("video_id", uri)
                    .append_pair("ratio", ratio)
                    .append_pair("line", "0");
                let source = Source {
                    url: play.to_string(),
                    name: None,
                    headers: BTreeMap::from([("User-Agent".into(), MOBILE_UA.into())]),
                };
                let format_id = if ratio == "default" {
                    "original"
                } else {
                    ratio
                };
                match mp4::inspect(&transport, &source, format_id, Site::Douyin, cancel).await {
                    Ok(format) => result.formats.push(format),
                    Err(error) if error.code == "CANCELLED" => return Err(error),
                    Err(_) => {} // Bounded candidate discovery, not silent task-quality fallback.
                }
            }
        }
        if result.formats.is_empty()
            && let Some(play) = video.pointer("/play_addr/url_list").and_then(first_url)
        {
            safe_url(play)?;
            result
                .formats
                .push(video_format("share", play, number(video, "height"), None));
        }
    }
    Ok(result)
}
fn parse_item(item: &Value, id: &str) -> Result<Resolved, Fault> {
    let title = text(item, "desc")
        .filter(|s| !s.is_empty())
        .unwrap_or(id)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let title = site_title(&title, id)?;
    let mut result = Resolved::new(title.clone());
    result.thumbnail = item
        .pointer("/video/cover/url_list")
        .and_then(first_url)
        .map(str::to_owned);
    if let Some(images) = item
        .get("images")
        .and_then(Value::as_array)
        .filter(|v| !v.is_empty())
    {
        for (i, image) in images.iter().enumerate() {
            let url = image.get("url_list").and_then(first_url).ok_or_else(|| {
                site_fault(
                    "NO_MEDIA",
                    Site::Douyin,
                    "An image has no downloadable URL; refusing an incomplete gallery",
                )
            })?;
            result.assets.push(asset(
                url,
                format!("{title}_{:03}_image.{}", i + 1, image_ext(url)),
                "https://www.douyin.com/",
            )?);
            if let Some(live) = image
                .pointer("/video/play_addr/url_list")
                .and_then(first_url)
            {
                result.assets.push(asset(
                    live,
                    format!("{title}_{:03}_live.mp4", i + 1),
                    "https://www.douyin.com/",
                )?);
            }
        }
        if let Some(music) = item.pointer("/music/play_url/url_list").and_then(first_url) {
            result.assets.push(asset(
                music,
                format!(
                    "{title}_music.{}",
                    if music.contains(".mp3") { "mp3" } else { "m4a" }
                ),
                "https://www.douyin.com/",
            )?);
        }
    }
    Ok(result)
}

async fn desktop(
    client: &MetadataClient,
    id: &str,
    cancel: &CancellationToken,
) -> Result<Resolved, Fault> {
    let url = Url::parse(&format!("https://www.douyin.com/jingxuan?modal_id={id}"))
        .expect("fixed desktop URL");
    let request = client
        .request(reqwest::Method::GET, &url)?
        .header(reqwest::header::USER_AGENT, DESKTOP_UA);
    let (_, html) = client.text(request, cancel).await?;
    let data = json_page::data_script(&html, "RENDER_DATA", Site::Douyin)?;
    desktop_item(&data, id)
}
fn desktop_media_url(value: &Value) -> Option<&str> {
    value
        .as_array()?
        .iter()
        .find_map(|value| value.as_str().or_else(|| text(value, "src")))
}
fn desktop_item(data: &Value, id: &str) -> Result<Resolved, Fault> {
    let item = data.pointer("/app/videoDetail").ok_or_else(|| {
        site_fault(
            "SITE_CHANGED",
            Site::Douyin,
            "Desktop page did not expose the selected work",
        )
    })?;
    match text(item, "awemeId") {
        Some(actual) if actual == id => {}
        Some(_) => {
            return Err(site_fault(
                "SOURCE_CHANGED",
                Site::Douyin,
                "Desktop page returned a different work",
            ));
        }
        None => {
            return Err(site_fault(
                "SITE_CHANGED",
                Site::Douyin,
                "Desktop work identifier is missing",
            ));
        }
    }
    if item
        .pointer("/entertainmentVideoPaidWay/paid_type")
        .and_then(Value::as_u64)
        .is_some_and(|v| v != 0)
    {
        return Err(site_fault(
            "UNSUPPORTED_TRANSPORT",
            Site::Douyin,
            "Paid-content playback is not supported by this adapter",
        ));
    }
    if let Some(images) = item
        .get("images")
        .and_then(Value::as_array)
        .filter(|images| !images.is_empty())
    {
        let mapped: Vec<_> = images
            .iter()
            .map(|image| {
                json!({
"url_list":image.get("urlList").and_then(desktop_media_url).map(|url| vec![url]),
                    "video":{"play_addr":{"url_list":image.pointer("/video/playAddr").and_then(desktop_media_url).map(|url| vec![url])}}
                })
            })
            .collect();
        let music = item.pointer("/music/playUrl");
        let music_urls = match music {
            Some(Value::String(url)) => json!([url]),
            Some(value) if value.is_array() => value.clone(),
            _ => Value::Null,
        };
        return parse_item(
            &json!({"desc":item.get("desc"),"images":mapped,"music":{"play_url":{"url_list":music_urls}}}),
            id,
        );
    }
    let title = site_title(text(item, "desc").unwrap_or(id), id)?;
    let mut result = Resolved::new(title);
    result.thumbnail = item
        .pointer("/video/cover")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let rates = item
        .pointer("/video/bitRateList")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            site_fault(
                "SITE_CHANGED",
                Site::Douyin,
                "Desktop video format list is missing",
            )
        })?;
    if rates.len() > 128 {
        return Err(site_fault(
            "SITE_CHANGED",
            Site::Douyin,
            "Desktop video format limit exceeded",
        ));
    }
    for rate in rates {
        // DASH needs separate audio/layout handling. A player decryption key
        // is not a direct unencrypted MP4, even when its container says mp4.
        if text(rate, "format") != Some("mp4")
            || rate
                .get("playerAccessKey")
                .is_some_and(|key| !key.is_null() && key.as_str() != Some(""))
        {
            continue;
        }
        let Some(url) = rate.get("playAddr").and_then(desktop_media_url) else {
            continue;
        };
        safe_url(url)?;
        let width = number(rate, "width").filter(|v| *v > 0);
        let height = number(rate, "height").filter(|v| *v > 0);
        let codec = match number(rate, "isH265") {
            Some(1) => "hevc",
            Some(0) => "h264",
            _ => "unknown",
        };
        let format_id = format!(
            "web-{}x{}-{codec}-{}",
            width.unwrap_or(0),
            height.unwrap_or(0),
            number(rate, "bitRate").unwrap_or(0)
        );
        let mut format = video_format(&format_id, url, height, number(rate, "dataSize"));
        format["width"] = json!(width);
        format["vcodec"] = json!(codec);
        format["http_headers"] = json!({"User-Agent":DESKTOP_UA});
        result.formats.push(format);
    }
    if result.formats.is_empty() {
        return Err(site_fault(
            "UNSUPPORTED_TRANSPORT",
            Site::Douyin,
            "No unencrypted progressive MP4 formats were exposed; DASH and keyed playback are not supported",
        ));
    }
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::super::mp4::dimensions;
    use super::*;
    #[test]
    fn desktop_formats_match_the_work_and_exclude_dash_or_keyed_payloads() {
        let data = json!({"app":{"videoDetail":{"awemeId":"123","desc":"Test","video":{"bitRateList":[
            {"format":"mp4","width":1920,"height":1080,"dataSize":12345,"isH265":1,"bitRate":100,"playAddr":[{"src":"https://cdn.example/video.mp4"}]},
            {"format":"dash","playAddr":["https://cdn.example/video-only.mp4"]},
            {"format":"mp4","playerAccessKey":"private-test-key","playAddr":["https://cdn.example/keyed.mp4"]}
        ]}}}});
        let result = desktop_item(&data, "123").unwrap();
        assert_eq!(result.formats.len(), 1);
        assert_eq!(result.formats[0]["width"], 1920);
        assert_eq!(result.formats[0]["height"], 1080);
        assert_eq!(result.formats[0]["filesize"], 12345);
        assert_eq!(result.formats[0]["vcodec"], "hevc");
        assert!(result.formats[0]["http_headers"].get("Cookie").is_none());
        assert_eq!(
            desktop_item(&data, "456").err().unwrap().code,
            "SOURCE_CHANGED"
        );
    }
    #[test]
    fn routes_and_mixed_assets() {
        for url in [
            "https://www.douyin.com/jingxuan?modal_id=123",
            "https://www.iesdouyin.com/share/video/123/",
            "https://www.douyin.com/note/123",
        ] {
            assert_eq!(ident(&Url::parse(url).unwrap()).as_deref(), Some("123"));
        }
        let page = r#"window._ROUTER_DATA={"loaderData":{"page":{"videoInfoRes":{"item_list":[{"aweme_id":"123","desc":"Test","images":[{"url_list":["https://example.org/a.webp"],"video":{"play_addr":{"url_list":["https://example.org/a.mp4"]}}}],"music":{"play_url":{"url_list":["https://example.org/a.mp3"]}}}]}}}};"#;
        let result = parse_item(&item_from_page(page).unwrap(), "123").unwrap();
        assert_eq!(result.assets.len(), 3);
        assert!(result.assets[1].name.as_ref().unwrap().contains("live"));
        assert!(
            result
                .assets
                .iter()
                .all(|s| !s.headers.contains_key("Cookie"))
        );
    }
    #[test]
    fn absent_bootstrap_is_not_treated_as_login_or_deletion() {
        assert_eq!(
            item_from_page("window._ROUTER_DATA={\"loaderData\":{\"page\":{}}}")
                .unwrap_err()
                .code,
            "SITE_CHANGED"
        );
        assert_eq!(item_from_page("window._ROUTER_DATA={\"loaderData\":{\"page\":{\"videoInfoRes\":{\"item_list\":[]}}}}").unwrap_err().code, "CONTENT_UNAVAILABLE");
    }
    #[test]
    fn complete_tkhd_inside_a_partial_moov_is_usable() {
        let mut tkhd = vec![0u8; 84];
        tkhd[40..44].copy_from_slice(&65536u32.to_be_bytes());
        tkhd[76..80].copy_from_slice(&(1920u32 << 16).to_be_bytes());
        tkhd[80..84].copy_from_slice(&(1080u32 << 16).to_be_bytes());
        let mut bytes = [
            1_000_000u32.to_be_bytes().as_slice(),
            b"moov",
            92u32.to_be_bytes().as_slice(),
            b"tkhd",
            &tkhd,
        ]
        .concat();
        assert_eq!(dimensions(&bytes, 0), Some((1920, 1080)));
        bytes[56..60].copy_from_slice(&0u32.to_be_bytes());
        bytes[60..64].copy_from_slice(&65536u32.to_be_bytes());
        assert_eq!(dimensions(&bytes, 0), Some((1080, 1920)));
        bytes.truncate(90);
        assert!(dimensions(&bytes, 0).is_none());
    }
    #[test]
    fn truncated_mp4_is_not_claimed_as_a_resolution() {
        assert!(dimensions(b"not-an-mp4", 0).is_none());
        let mut box_data = vec![0; 92];
        box_data[..4].copy_from_slice(&92u32.to_be_bytes());
        box_data[4..8].copy_from_slice(b"tkhd");
        box_data[84..88].copy_from_slice(&(960u32 << 16).to_be_bytes());
        box_data[88..92].copy_from_slice(&(540u32 << 16).to_be_bytes());
        assert_eq!(dimensions(&box_data, 0), Some((960, 540)));
    }
}
