use super::*;
fn ident(url: &Url) -> Option<String> {
    // Both explore and shared discovery links may have query capabilities. Keep
    // the complete query private; do not strip/reconstruct xsec_token.
    let parts: Vec<_> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let note = match parts.as_slice() {
        ["explore", id] | ["discovery", "item", id] | ["user", "profile", _, id] => *id,
        _ => return None,
    };
    (note.len() == 24 && note.bytes().all(|b| b.is_ascii_hexdigit())).then(|| note.to_owned())
}
pub(super) async fn resolve(
    client: &MetadataClient,
    url: Url,
    cancel: &CancellationToken,
) -> Result<Resolved, Fault> {
    let expected = ident(&url);
    if expected.is_none() && !matches!(url.host_str(), Some("xhslink.com" | "www.xhslink.com")) {
        return Err(site_fault(
            "URL_UNSUPPORTED",
            Site::Xiaohongshu,
            "Use a full note share link, not a home/feed page",
        ));
    }
    let (final_url, page) = client.get(&url, cancel).await?;
    let id=ident(&final_url).ok_or_else(||site_fault("NOTE_UNAVAILABLE",Site::Xiaohongshu,"Share did not resolve to a note; obtain a current complete share link. This does not by itself prove login is required"))?;
    if expected.as_ref().is_some_and(|expected| expected != &id) {
        return Err(site_fault(
            "SOURCE_CHANGED",
            Site::Xiaohongshu,
            "Share redirected to a different note",
        ));
    }
    let state = json_page::assignment(&page, "window.__INITIAL_STATE__", Site::Xiaohongshu)?;
    let note=state.get("note").and_then(|v|v.get("noteDetailMap")).and_then(|v|v.get(&id)).and_then(|v|v.get("note"))
        .filter(|v|v.is_object() && !v.as_object().unwrap().is_empty())
        .ok_or_else(||site_fault("NOTE_UNAVAILABLE",Site::Xiaohongshu,"No selected note data: use a current complete share link including its share parameters; if the browser requires login, run dl login xiaohongshu (or add --browser). The note may also be removed."))?;
    parse_note(note, &id)
}
fn parse_note(note: &Value, id: &str) -> Result<Resolved, Fault> {
    if text(note, "noteId").is_some_and(|actual| actual != id) {
        return Err(site_fault(
            "SOURCE_CHANGED",
            Site::Xiaohongshu,
            "Page returned a different note",
        ));
    }
    let title = text(note, "title")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| text(note, "desc"))
        .unwrap_or(id);
    let title = site_title(title, id)?;
    let mut result = Resolved::new(title.clone());
    let images = note.get("imageList").and_then(Value::as_array);
    result.thumbnail = images
        .and_then(|a| a.first())
        .and_then(|v| text(v, "urlDefault").or_else(|| text(v, "urlPre")))
        .map(str::to_owned);
    if text(note, "type") == Some("video") {
        if let Some(codecs) = note
            .pointer("/video/media/stream")
            .and_then(Value::as_object)
        {
            for (codec, streams) in codecs {
                if let Some(streams) = streams.as_array() {
                    for (i, stream) in streams.iter().enumerate() {
                        let url = text(stream, "masterUrl")
                            .or_else(|| stream.get("backupUrls").and_then(first_url));
                        if let Some(url) = url {
                            safe_url(url)?;
                            let mut format = video_format(
                                &format!("{codec}-{i}"),
                                url,
                                number(stream, "height"),
                                number(stream, "size"),
                            );
                            format["width"] = json!(number(stream, "width"));
                            format["http_headers"] = json!({"User-Agent":DESKTOP_UA,"Referer":"https://www.xiaohongshu.com/"});
                            result.formats.push(format);
                        }
                    }
                }
            }
        }
        if result.formats.is_empty() {
            return Err(site_fault(
                "NO_MEDIA",
                Site::Xiaohongshu,
                "Selected video note contains no available video streams",
            ));
        }
    } else if text(note, "type") == Some("normal") {
        let images = images.filter(|v| !v.is_empty()).ok_or_else(|| {
            site_fault(
                "NO_MEDIA",
                Site::Xiaohongshu,
                "Selected image note contains no images",
            )
        })?;
        for (i, image) in images.iter().enumerate() {
            let url = text(image, "urlDefault")
                .or_else(|| text(image, "url"))
                .or_else(|| {
                    image
                        .get("infoList")?
                        .as_array()?
                        .iter()
                        .find_map(|v| text(v, "url"))
                })
                .ok_or_else(|| {
                    site_fault(
                        "NO_MEDIA",
                        Site::Xiaohongshu,
                        "Missing image source; refusing an incomplete gallery",
                    )
                })?;
            // Preserve provider-advertised assets. Do not promise original quality
            // by guessing an undocumented CDN URL from a thumbnail identifier.
            result.assets.push(asset(
                url,
                format!("{title}_{:03}_image.{}", i + 1, image_ext(url)),
                "https://www.xiaohongshu.com/",
            )?);
            if image.get("livePhoto").and_then(Value::as_bool) == Some(true) {
                let live = image
                    .get("stream")
                    .and_then(Value::as_object)
                    .and_then(|streams| {
                        ["h264", "h265"]
                            .into_iter()
                            .filter_map(|k| streams.get(k)?.as_array())
                            .flatten()
                            .find_map(|s| {
                                text(s, "masterUrl")
                                    .or_else(|| s.get("backupUrls").and_then(first_url))
                            })
                    })
                    .ok_or_else(|| {
                        site_fault(
                            "NO_MEDIA",
                            Site::Xiaohongshu,
                            "Live Photo is present but its video is missing",
                        )
                    })?;
                result.assets.push(asset(
                    live,
                    format!("{title}_{:03}_live.mp4", i + 1),
                    "https://www.xiaohongshu.com/",
                )?);
            }
        }
    } else {
        return Err(site_fault(
            "SITE_CHANGED",
            Site::Xiaohongshu,
            "Unknown note type; refusing to misclassify it as a video",
        ));
    }
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blank_and_long_captions_keep_safe_distinct_asset_names() {
        let mut note = json!({"type":"normal","title":" \n\t","imageList":[{"urlDefault":"https://example.org/a.jpg"},{"urlDefault":"https://example.org/b.jpg"}]});
        assert_eq!(parse_note(&note, "note-id").unwrap().title, "note-id");
        note["title"] = json!("花".repeat(100));
        let result = parse_note(&note, "note-id").unwrap();
        let first = result.assets[0].name.as_ref().unwrap();
        let second = result.assets[1].name.as_ref().unwrap();
        assert!(first.len() <= 180 && second.len() <= 180);
        assert!(first.ends_with("_001_image.jpg"));
        assert!(second.ends_with("_002_image.jpg"));
        assert_ne!(first, second);
    }
    #[test]
    fn image_live_and_video_notes() {
        let note = json!({"type":"normal","title":"花园","imageList":[{"urlDefault":"https://example.org/image.webp","livePhoto":true,"stream":{"h264":[{"masterUrl":"https://example.org/live.mp4"}]}}]});
        let result = parse_note(&note, "0123456789abcdef01234567").unwrap();
        assert_eq!(result.assets.len(), 2);
        assert!(result.formats.is_empty());
        let note = json!({"type":"video","title":"video","video":{"media":{"stream":{"h264":[{"masterUrl":"https://example.org/v.mp4","height":720,"size":1024}]}}}});
        let result = parse_note(&note, "0123456789abcdef01234567").unwrap();
        assert_eq!(result.formats[0]["height"], 720);
        let (probe, _) = media::parse(
            &json!({"title":result.title,"formats":result.formats}),
            &Source::url("https://www.xiaohongshu.com/".into()),
        )
        .unwrap();
        assert_eq!(probe.variants.len(), 1);
        assert!(
            !serde_json::to_string(&probe)
                .unwrap()
                .contains("example.org")
        );
        assert!(parse_note(&json!({"type":"normal","imageList":[{}]}), "id").is_err());
    }
}
