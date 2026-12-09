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
            Err(e) => return Err(e),
        }
    }
    let item = item.ok_or_else(|| {
        site_fault(
            "SITE_CHANGED",
            Site::Douyin,
            "Share metadata was not available",
        )
    })?;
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
                match inspect_play(&transport, play.as_str(), ratio, cancel).await {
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
    let title = http::safe_name(&title)?;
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
async fn inspect_play(
    client: &http::Client,
    url: &str,
    id: &str,
    cancel: &CancellationToken,
) -> Result<Value, Fault> {
    let source = Source {
        url: url.into(),
        name: None,
        headers: BTreeMap::from([("User-Agent".into(), MOBILE_UA.into())]),
    };
    let req = http::request(client, &source)?.header(reqwest::header::RANGE, "bytes=0-65535");
    let response = tokio::select! {biased; _=cancel.cancelled()=>return Err(Fault::cancelled()), r=req.send()=>r.map_err(|e|Fault::network("site",e))?};
    if !response.status().is_success() {
        return Err(site_fault(
            "NO_MEDIA",
            Site::Douyin,
            "Play candidate was unavailable",
        ));
    }
    let url = response.url().to_string();
    let size = if response.status() == reqwest::StatusCode::PARTIAL_CONTENT {
        response
            .headers()
            .get("content-range")
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.rsplit('/').next())
            .and_then(|s| s.parse::<u64>().ok())
    } else {
        response.content_length()
    };
    // Never read an entire original file merely to discover a quality.
    let mut stream = response.bytes_stream();
    let mut prefix = Vec::new();
    while prefix.len() < 65536 {
        let part = tokio::select! {biased; _=cancel.cancelled()=>return Err(Fault::cancelled()), r=stream.next()=>r};
        match part {
            Some(Ok(bytes)) => {
                prefix.extend_from_slice(&bytes[..bytes.len().min(65536 - prefix.len())])
            }
            Some(Err(e)) => return Err(Fault::network("site", e)),
            None => break,
        }
    }
    let height = dimensions(&prefix, 0).map(|(_, h)| u64::from(h));
    let mut format = video_format(id, &url, height, size);
    format["http_headers"] = json!({"User-Agent":MOBILE_UA});
    Ok(format)
}
fn dimensions(bytes: &[u8], depth: usize) -> Option<(u32, u32)> {
    if depth > 4 {
        return None;
    }
    let mut offset = 0;
    while offset + 8 <= bytes.len() {
        let remaining = &bytes[offset..];
        let short = u32::from_be_bytes(remaining[..4].try_into().ok()?);
        let (size, header) = match short {
            0 => (remaining.len(), 8),
            1 if remaining.len() >= 16 => (
                usize::try_from(u64::from_be_bytes(remaining[8..16].try_into().ok()?)).ok()?,
                16,
            ),
            1 => return None,
            n => (n as usize, 8),
        };
        if size < header {
            return None;
        }
        let kind = &remaining[4..8];
        let payload = &remaining[header..size.min(remaining.len())];
        // A large moov/trak can extend beyond the bounded prefix. Its complete
        // child tkhd is still useful; never treat a truncated tkhd as complete.
        if matches!(kind, b"moov" | b"trak")
            && let Some(value) = dimensions(payload, depth + 1)
        {
            return Some(value);
        } else if kind == b"tkhd" && size <= remaining.len() {
            let matrix = match payload.first()? {
                0 => 40,
                1 => 52,
                _ => return None,
            };
            if payload.len() < matrix + 44 {
                return None;
            }
            let read =
                |p| u32::from_be_bytes(payload[p..p + 4].try_into().expect("checked tkhd bounds"));
            let (mut w, mut h) = (read(matrix + 36) >> 16, read(matrix + 40) >> 16);
            if read(matrix) == 0 && read(matrix + 4) != 0 {
                std::mem::swap(&mut w, &mut h);
            }
            if w > 0 && h > 0 && w <= 32768 && h <= 32768 {
                return Some((w, h));
            }
        }
        if size > remaining.len() {
            return None;
        }
        offset += size;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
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
