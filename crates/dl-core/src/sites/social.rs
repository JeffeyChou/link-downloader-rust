//! First-party post metadata. Only HTTPS media on the provider's CDN may
//! become a file source. Album ordering follows the post, never the page feed.
use super::*;
fn invalid(site: Site) -> Fault {
    site_fault(
        "SITE_CHANGED",
        site,
        "Missing or invalid post media metadata",
    )
}
fn cdn(raw: &str, site: Site) -> Result<Url, Fault> {
    let url = safe_url(raw)?;
    let h = url.host_str().unwrap_or("");
    if url.scheme() != "https"
        || url.port().is_some()
        || !match site {
            Site::X => matches!(h, "pbs.twimg.com" | "video.twimg.com"),
            Site::Instagram => {
                within(h, "cdninstagram.com") || within(h, "fbcdn.net") || h == "www.instagram.com"
            }
            _ => false,
        }
    {
        return Err(invalid(site));
    }
    Ok(url)
}
fn add(post: &mut Resolved, site: Site, raw: &str, video: bool) -> Result<(), Fault> {
    let mut url = cdn(raw, site)?;
    if !video && site == Site::X {
        let format = url
            .path()
            .rsplit('.')
            .next()
            .filter(|s| matches!(*s, "jpg" | "jpeg" | "png" | "webp"))
            .map(str::to_owned)
            .or_else(|| {
                url.query_pairs()
                    .find(|(k, _)| k == "format")
                    .map(|(_, v)| v.into_owned())
            });
        if let Some(fmt) = format {
            if url.path().ends_with(&format!(".{fmt}")) {
                let p = url.path().trim_end_matches(&format!(".{fmt}")).to_owned();
                url.set_path(&p);
            }
            url.set_query(None);
            url.query_pairs_mut()
                .append_pair("format", &fmt)
                .append_pair("name", "orig");
        }
    }
    let ext = if video {
        "mp4"
    } else {
        image_ext(url.as_str())
    };
    post.assets.push(asset(
        url.as_str(),
        format!("{}-{:02}.{ext}", post.title, post.assets.len() + 1),
        site.login_url(),
    )?);
    Ok(())
}
fn validate_count(rows: &[Value], site: Site) -> Result<(), Fault> {
    if rows.is_empty() || rows.len() > 200 {
        return Err(invalid(site));
    }
    Ok(())
}
fn x_assets(v: &Value, id: &str) -> Result<Resolved, Fault> {
    let mut post = Resolved::new(format!("X-{id}"));
    if v["id_str"].as_str().is_some_and(|s| s != id) {
        return Err(invalid(Site::X));
    }
    let rows = v["mediaDetails"]
        .as_array()
        .or_else(|| v["photos"].as_array())
        .ok_or_else(|| site_fault("NO_MEDIA", Site::X, "The public embed has no post media"))?;
    validate_count(rows, Site::X)?;
    for row in rows {
        match row["type"].as_str().unwrap_or("photo") {
            "photo" => add(
                &mut post,
                Site::X,
                row["media_url_https"]
                    .as_str()
                    .or(row["url"].as_str())
                    .ok_or_else(|| invalid(Site::X))?,
                false,
            )?,
            "video" | "animated_gif" => {
                let variants = row["video_info"]["variants"]
                    .as_array()
                    .ok_or_else(|| invalid(Site::X))?;
                let best = variants
                    .iter()
                    .filter(|x| x["content_type"] == "video/mp4")
                    .max_by_key(|x| x["bitrate"].as_u64().unwrap_or(0))
                    .ok_or_else(|| invalid(Site::X))?;
                add(
                    &mut post,
                    Site::X,
                    best["url"].as_str().ok_or_else(|| invalid(Site::X))?,
                    true,
                )?;
            }
            _ => return Err(invalid(Site::X)),
        }
    }
    Ok(post)
}
fn instagram_assets(item: &Value, code: &str) -> Result<Resolved, Fault> {
    if item["code"].as_str().is_some_and(|c| c != code) {
        return Err(invalid(Site::Instagram));
    }
    let mut post = Resolved::new(format!("Instagram-{code}"));
    let rows = item["carousel_media"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(item));
    validate_count(rows, Site::Instagram)?;
    for row in rows {
        let video = row["media_type"] == 2;
        let list = if video {
            &row["video_versions"]
        } else {
            &row["image_versions2"]["candidates"]
        };
        let best = list
            .as_array()
            .and_then(|a| {
                a.iter()
                    .filter(|v| v["url"].is_string())
                    .max_by_key(|v| v["width"].as_u64().unwrap_or(0))
            })
            .ok_or_else(|| invalid(Site::Instagram))?;
        add(
            &mut post,
            Site::Instagram,
            best["url"].as_str().unwrap(),
            video,
        )?;
    }
    Ok(post)
}
fn instagram_embed(page: &str, code: &str) -> Option<Resolved> {
    // Instagram serializes the embed context as a JSON string inside its
    // bootstrap object. Parse exactly that value, without evaluating scripts.
    let tail = page.split_once("\"contextJSON\":")?.1.trim_start();
    let encoded = serde_json::Deserializer::from_str(tail)
        .into_iter::<String>()
        .next()?
        .ok()?;
    let context: Value = serde_json::from_str(&encoded).ok()?;
    let post = &context["gql_data"]["shortcode_media"];
    if post["shortcode"].as_str() != Some(code) {
        return None;
    }
    let mut result = Resolved::new(format!("Instagram-{code}"));
    let mut append = |node: &Value| {
        let video = node["is_video"].as_bool()?;
        let raw = node[if video { "video_url" } else { "display_url" }].as_str()?;
        add(&mut result, Site::Instagram, raw, video).ok()
    };
    if post["__typename"] == "GraphSidecar" || post.get("edge_sidecar_to_children").is_some() {
        let nodes = post["edge_sidecar_to_children"]["edges"].as_array()?;
        validate_count(nodes, Site::Instagram).ok()?;
        for n in nodes {
            append(&n["node"])?
        }
    } else {
        append(post)?
    }
    Some(result)
}
pub(super) async fn resolve(
    client: &MetadataClient,
    url: &Url,
    cancel: &CancellationToken,
) -> Result<Resolved, Fault> {
    let site = client.site;
    let parts: Vec<_> = url.path().trim_matches('/').split('/').collect();
    let bad = || site_fault("URL_UNSUPPORTED", site, "Paste a single post or reel link");
    if site == Site::Instagram {
        let ["p" | "reel" | "tv", code] = parts.as_slice() else {
            return Err(bad());
        };
        let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        if code.is_empty() || code.len() > 14 {
            return Err(bad());
        }
        let id = code
            .bytes()
            .try_fold(0u64, |v, c| {
                v.checked_mul(64)?
                    .checked_add(alphabet.iter().position(|b| *b == c)? as u64)
            })
            .ok_or_else(bad)?;
        // The public embed often includes the entire album without a login.
        let embed = Url::parse(&format!(
            "https://www.instagram.com/p/{code}/embed/captioned/"
        ))
        .unwrap();
        let request = client
            .request(reqwest::Method::GET, &embed)?
            .header(reqwest::header::USER_AGENT, MOBILE_UA);
        match client.text(request, cancel).await {
            Ok((_, page)) => {
                if let Some(post) = instagram_embed(&page, code) {
                    return Ok(post);
                }
            }
            Err(e) if !matches!(e.code.as_str(), "AUTH_REQUIRED" | "SITE_CHALLENGE") => {
                return Err(e);
            }
            _ => {}
        }
        let api = Url::parse(&format!(
            "https://www.instagram.com/api/v1/media/{id}/info/"
        ))
        .unwrap();
        let req = client
            .request(reqwest::Method::GET, &api)?
            .header("X-IG-App-ID", "936619743392459");
        let (final_url, s) = client.text(req, cancel).await?;
        if final_url.path().starts_with("/accounts/login") {
            return Err(site_fault(
                "AUTH_REQUIRED",
                site,
                "Instagram requests login",
            ));
        }
        let value: Value = serde_json::from_str(&s).map_err(|_| invalid(site))?;
        if value["require_login"] == true || value["message"] == "login_required" {
            return Err(site_fault(
                "AUTH_REQUIRED",
                site,
                "Instagram requests login",
            ));
        }
        return instagram_assets(&value["items"][0], code);
    }
    let i = parts.iter().position(|s| *s == "status").ok_or_else(bad)?;
    let id = parts
        .get(i + 1)
        .filter(|s| s.len() <= 20 && !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(bad)?;
    let mut api = Url::parse("https://cdn.syndication.twimg.com/tweet-result").unwrap();
    // Public parameter used by the embedded tweet widget.
    api.query_pairs_mut()
        .append_pair("id", id)
        .append_pair("token", &embed_token(id.parse().map_err(|_| bad())?))
        .append_pair("lang", "en");
    let (_, s) = client.get(&api, cancel).await?;
    let value: Value = serde_json::from_str(&s).map_err(|_| invalid(site))?;
    if value.as_object().is_some_and(|o| o.is_empty()) || value["__typename"] == "TweetTombstone" {
        if value["tombstone"]["text"]["text"]
            .as_str()
            .is_some_and(|s| s.to_lowercase().contains("protected"))
        {
            return Err(site_fault(
                "AUTH_REQUIRED",
                site,
                "X restricts this post to authorized accounts",
            ));
        }
        return Err(site_fault(
            "CONTENT_UNAVAILABLE",
            site,
            "X did not expose this post to the public embed",
        ));
    }
    x_assets(&value, id)
}
fn embed_token(id: u64) -> String {
    let v = (id as f64 / 1e15) * std::f64::consts::PI;
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut int = v as u64;
    let mut s = Vec::new();
    while int != 0 {
        s.push(digits[(int % 36) as usize]);
        int /= 36
    }
    s.reverse();
    let mut frac = v.fract();
    let mut delta = (v.next_up() - v) * 0.5;
    while frac > delta && s.len() < 64 {
        frac *= 36.;
        delta *= 36.;
        let digit = frac as usize;
        frac -= digit as f64;
        s.push(digits[digit.min(35)]);
        if frac > 0.5 && frac + delta >= 1. {
            for c in s.iter_mut().rev() {
                let j = digits.iter().position(|d| d == c).unwrap();
                *c = digits[(j + 1) % 36];
                if j < 35 {
                    break;
                }
            }
            break;
        }
    }
    s.into_iter()
        .filter(|c| *c != b'0')
        .map(char::from)
        .collect()
}
/// Optional metadata-only fallback for X posts the public widget omits.
/// The executable receives a single post on stdin and a site-scoped cookie
/// file. Its output is subject to the same CDN and collection bounds.
pub(super) async fn x_fallback(
    engine: &Engine,
    url: &Url,
    cancel: &CancellationToken,
    original: Fault,
) -> Result<Resolved, Fault> {
    use std::ffi::OsString;
    let path: Vec<_> = url.path().trim_matches('/').split('/').collect();
    let id = path
        .iter()
        .position(|v| *v == "status")
        .and_then(|i| path.get(i + 1))
        .filter(|s| !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| invalid(Site::X))?;
    let canonical = format!("https://x.com/i/web/status/{id}");
    let cookies = engine.extractor_cookie_file(&Source::url(canonical.clone()))?;
    let exe = std::env::var_os("DL_GALLERY_DL").unwrap_or_else(|| "gallery-dl".into());
    let mut args: Vec<OsString> = [
        "--config-ignore",
        "--no-input",
        "--get-urls",
        "--range",
        "1-201",
        "--input-file",
        "-",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    if let Some(file) = &cookies {
        args.extend(["--cookies".into(), file.path().into()])
    }
    let out = match crate::process::run(
        &exe,
        &args,
        format!("{canonical}\n").as_bytes(),
        cancel,
        Duration::from_secs(35),
    )
    .await
    {
        Ok(o) => o,
        Err(e) if e.code == "DEPENDENCY_MISSING" && cookies.is_some() => {
            return Err(site_fault(
                "DEPENDENCY_MISSING",
                Site::X,
                "Install gallery-dl or set DL_GALLERY_DL for authenticated X extraction",
            ));
        }
        Err(e) if e.code == "DEPENDENCY_MISSING" => return Err(original),
        Err(e) => return Err(e),
    };
    if !out.success {
        let reason = String::from_utf8_lossy(&out.stderr).to_lowercase();
        if [
            "login required",
            "authentication required",
            "protected",
            "loginrequired",
            "login needed",
        ]
        .iter()
        .any(|p| reason.contains(p))
        {
            return Err(site_fault(
                "AUTH_REQUIRED",
                Site::X,
                "X requests an authorized account",
            ));
        }
        return Err(original);
    }
    let mut result = Resolved::new(format!("X-{id}"));
    for line in std::str::from_utf8(&out.stdout)
        .map_err(|_| invalid(Site::X))?
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if result.assets.len() >= 200 {
            return Err(invalid(Site::X));
        }
        let media = cdn(line, Site::X)?;
        let video = media.host_str() == Some("video.twimg.com");
        if video && !media.path().ends_with(".mp4") {
            return Err(invalid(Site::X));
        }
        add(&mut result, Site::X, line, video)?;
    }
    if result.assets.is_empty() {
        return Err(original);
    }
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_albums_keep_order_and_scope() {
        let x = json!({"mediaDetails":[{"type":"photo","media_url_https":"https://pbs.twimg.com/media/a.jpg"},{"type":"video","video_info":{"variants":[{"content_type":"video/mp4","url":"https://video.twimg.com/v.mp4"}]}}]});
        let items = x_assets(&x, "1").unwrap().assets;
        assert_eq!(items.len(), 2);
        assert!(items[0].url.ends_with("format=jpg&name=orig"));
        let mut ig = json!({"carousel_media":[{"image_versions2":{"candidates":[{"url":"https://a.cdninstagram.com/x.jpg"}]}},{"media_type":2,"video_versions":[{"url":"https://b.fbcdn.net/y.mp4"}]}]});
        assert_eq!(instagram_assets(&ig, "ABC").unwrap().assets.len(), 2);
        ig["carousel_media"][0]["image_versions2"]["candidates"][0]["url"] =
            json!("https://evil.test/a.jpg");
        assert!(instagram_assets(&ig, "ABC").is_err());
    }
}
