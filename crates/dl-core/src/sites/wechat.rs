use super::*;
const PARSE_API: &str = "https://yuanbao.tencent.com/api/weixin/get_parse_result";
const FEED_API: &str = "https://channels.weixin.qq.com/finder-preview/api/feed/get_feed_info";
fn ident(url: &Url) -> Option<String> {
    let id = match url.host_str()? {
        "weixin.qq.com" => url
            .path()
            .strip_prefix("/sph/")
            .map(|s| s.trim_end_matches('/').to_owned()),
        "channels.weixin.qq.com" if url.path() == "/finder-preview/pages/sph" => url
            .query_pairs()
            .find(|(k, _)| k == "id")
            .map(|(_, v)| v.into_owned()),
        _ => None,
    }?;
    (!id.is_empty()
        && id.len() <= 80
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)))
    .then_some(id)
}
fn playback(value: &Value) -> Result<(String, String), Fault> {
    let raw=value.pointer("/data/playable_url").and_then(Value::as_str)
        .ok_or_else(||site_fault("NO_MEDIA",Site::Wechat,"Session parser returned no playable share; it may be unavailable or the session may need renewal"))?;
    let url = safe_url(raw)?;
    if url.scheme() != "https"
        || url.host_str() != Some("channels.weixin.qq.com")
        || url.port().is_some_and(|p| p != 443)
    {
        return Err(site_fault(
            "COOKIE_SCOPE",
            Site::Wechat,
            "Refusing a playback token for an unexpected host",
        ));
    }
    let token = url
        .query_pairs()
        .find(|(k, _)| k == "token")
        .map(|(_, v)| v.into_owned());
    let eid = url
        .query_pairs()
        .find(|(k, _)| k == "eid")
        .map(|(_, v)| v.into_owned());
    match (token, eid) {
        (Some(token), Some(eid))
            if !token.is_empty() && !eid.is_empty() && token.len() <= 8192 && eid.len() <= 1024 =>
        {
            Ok((token, eid))
        }
        _ => Err(site_fault(
            "SITE_CHANGED",
            Site::Wechat,
            "Playback response lacks the required token/eid",
        )),
    }
}
pub(super) async fn resolve(
    client: &MetadataClient,
    url: Url,
    cancel: &CancellationToken,
) -> Result<Resolved, Fault> {
    let id=ident(&url).ok_or_else(||site_fault("URL_UNSUPPORTED",Site::Wechat,"Expected a WeChat Channels sph share, not an official-account article or Tencent Video URL"))?;
    if !session::has_cookie(
        &client.jar,
        &Url::parse(PARSE_API).expect("fixed parse API"),
    ) {
        return Err(site_fault(
            "AUTH_REQUIRED",
            Site::Wechat,
            "Authorize a Yuanbao web session: account.login {site:wechat}, scan its QR in the browser, then account.import; no old session is read automatically",
        ));
    }
    // Deterministic URL parser API, not a model/chat endpoint.
    let parsed=client.post(PARSE_API,json!({"type":"video_channel_url","url":format!("https://weixin.qq.com/sph/{id}"),"scene":1}),cancel).await?;
    let (token, eid) = playback(&parsed)?;
    let feed = client
        .post(
            FEED_API,
            json!({"baseReq":{"generalToken":token},"exportId":eid}),
            cancel,
        )
        .await?;
    let mut result = parse_feed(&feed, &id)?;
    let transport = http::client()?;
    for format in &mut result.formats {
        let source = Source {
            url: text(format, "url")
                .expect("validated feed format")
                .to_owned(),
            name: None,
            headers: BTreeMap::from([
                ("User-Agent".into(), DESKTOP_UA.into()),
                ("Referer".into(), "https://channels.weixin.qq.com/".into()),
            ]),
        };
        let format_id = text(format, "format_id").expect("validated feed format");
        match mp4::inspect(&transport, &source, format_id, Site::Wechat, cancel).await {
            Ok(inspected) => *format = inspected,
            Err(error) if error.code == "CANCELLED" => return Err(error),
            Err(_) => {} // Keep unverified metadata explicit; never guess dimensions.
        }
    }
    Ok(result)
}
fn parse_feed(feed: &Value, id: &str) -> Result<Resolved, Fault> {
    if feed.get("errCode").and_then(Value::as_i64) != Some(0) {
        return Err(site_fault(
            "CONTENT_UNAVAILABLE",
            Site::Wechat,
            "WeChat did not grant playable feed access",
        ));
    }
    let video = feed
        .pointer("/data/feedInfo")
        .ok_or_else(|| site_fault("SITE_CHANGED", Site::Wechat, "Feed metadata is missing"))?;
    if std::iter::once(video)
        .chain([
            &video["h264VideoInfo"],
            &video["h265VideoInfo"],
            &video["videoUrl"],
        ])
        .any(|node| {
            node.get("decodeKey")
                .is_some_and(|v| !v.is_null() && v != 0 && v != "0" && v != "")
        })
    {
        return Err(site_fault(
            "UNSUPPORTED_TRANSPORT",
            Site::Wechat,
            "Encrypted feed bytes are not accepted as a playable file",
        ));
    }
    let mut result = Resolved::new(site_title(text(video, "description").unwrap_or(id), id)?);
    for key in ["h264VideoInfo", "h265VideoInfo", "videoUrl"] {
        let node = &video[key];
        let Some(raw) = node.as_str().or_else(|| text(node, "videoUrl")) else {
            continue;
        };
        let url = safe_url(raw)?;
        if url.scheme() != "https"
            || url.host_str() != Some("finder.video.qq.com")
            || url.port().is_some_and(|p| p != 443)
        {
            continue;
        }
        if result.formats.iter().any(|v| text(v, "url") == Some(raw)) {
            continue;
        }
        let mut format = video_format(key, raw, number(node, "height"), number(node, "fileSize"));
        format["http_headers"] =
            json!({"User-Agent":DESKTOP_UA,"Referer":"https://channels.weixin.qq.com/"});
        result.formats.push(format);
    }
    result.thumbnail = text(video, "coverUrl")
        .filter(|s| safe_url(s).is_ok())
        .map(str::to_owned);
    if result.formats.is_empty() {
        return Err(site_fault(
            "NO_MEDIA",
            Site::Wechat,
            "No permitted playable video URLs; image/encrypted/private feeds are not silently downloaded",
        ));
    }
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn share_token_and_feed_validation() {
        let url =
            Url::parse("https://channels.weixin.qq.com/finder-preview/pages/sph?id=ADnxhdolX4")
                .unwrap();
        assert_eq!(ident(&url).as_deref(), Some("ADnxhdolX4"));
        assert!(ident(&Url::parse("https://weixin.qq.com/sph/abc/other").unwrap()).is_none());
        let data = json!({"data":{"wx_export_id":"wrong","playable_url":"https://channels.weixin.qq.com/finder-preview/pages/feed?token=PRIVATE&eid=right"}});
        let (_, eid) = playback(&data).unwrap();
        assert_eq!(eid, "right");
        assert!(
            playback(&json!({"data":{"playable_url":"https://evil.test/?token=PRIVATE&eid=x"}}))
                .is_err()
        );
        let data = json!({"errCode":0,"data":{"feedInfo":{"description":"fixture","videoUrl":"https://finder.video.qq.com/video.mp4?token=PRIVATE"}}});
        let resolved = parse_feed(&data, "id").unwrap();
        let (probe, _) = media::parse(
            &json!({"title":resolved.title,"formats":resolved.formats}),
            &Source::url("https://weixin.qq.com/sph/id".into()),
        )
        .unwrap();
        assert!(!serde_json::to_string(&probe).unwrap().contains("PRIVATE"));
        assert!(parse_feed(&json!({"errCode":0,"data":{"feedInfo":{"decodeKey":"123","videoUrl":"https://finder.video.qq.com/a"}}}),"id").is_err());
    }
    #[tokio::test]
    async fn missing_session_is_actionable_without_a_network_request() {
        let temp = tempfile::tempdir().unwrap();
        let engine = Engine::open(temp.path()).unwrap();
        let error = engine
            .probe(
                Source::url("https://weixin.qq.com/sph/example".into()),
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, "AUTH_REQUIRED");
        assert!(error.blocked());
    }
}
