use crate::model::{Fault, Probe, Source};
use reqwest::{RequestBuilder, StatusCode, header};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub(crate) struct Client {
    open: reqwest::Client,
    scoped: reqwest::Client,
}
fn build_client(scoped: bool) -> Result<reqwest::Client, Fault> {
    reqwest::Client::builder()
        .user_agent("downloader-cli-rust/0.1")
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        // Signed input URLs must not become automatic Referer headers.
        .referer(false)
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 8 { return attempt.error("Redirect limit exceeded"); }
            let target = attempt.url();
            if !matches!(target.scheme(),"http"|"https") || !target.username().is_empty() || target.password().is_some() {
                return attempt.error("Unsafe redirect target");
            }
            if target.scheme()=="http" && attempt.previous().last().is_some_and(|u|u.scheme()=="https") {
                return attempt.error("HTTPS downgrade refused");
            }
            if scoped && attempt.previous().first().is_some_and(|u|u.origin()!=target.origin()) {
                return attempt.error("Caller headers cannot cross an origin boundary; resolve the destination explicitly");
            }
            attempt.follow()
        }))
        .build().map_err(|e|Fault::network("http_client",e))
}
pub(crate) fn client() -> Result<Client, Fault> {
    Ok(Client {
        open: build_client(false)?,
        scoped: build_client(true)?,
    })
}
pub(crate) fn public_header(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "user-agent"
            | "accept"
            | "accept-language"
            | "sec-fetch-mode"
            | "sec-fetch-site"
            | "sec-fetch-dest"
            | "sec-fetch-user"
            | "cache-control"
            | "pragma"
            | "dnt"
    )
}
pub(crate) fn request(client: &Client, source: &Source) -> Result<RequestBuilder, Fault> {
    if source.url.chars().any(char::is_control) {
        return Err(Fault::new(
            "INVALID_URL",
            "probe",
            "URL contains control characters",
        ));
    }
    let url = reqwest::Url::parse(&source.url)
        .map_err(|_| Fault::new("INVALID_URL", "probe", "Provide one absolute HTTP(S) URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(Fault::new(
            "INVALID_URL",
            "probe",
            "Only HTTP(S) URLs without embedded credentials are accepted",
        ));
    }
    let client = if source.headers.keys().any(|k| !public_header(k)) {
        &client.scoped
    } else {
        &client.open
    };
    let mut builder = client.get(url);
    for (k, v) in &source.headers {
        if matches!(
            k.to_ascii_lowercase().as_str(),
            "host"
                | "content-length"
                | "range"
                | "if-range"
                | "accept-encoding"
                | "connection"
                | "proxy-connection"
                | "transfer-encoding"
                | "te"
                | "trailer"
                | "upgrade"
        ) {
            return Err(Fault::new(
                "INVALID_HEADER",
                "probe",
                "Host/framing/range/encoding headers are controlled by the transfer engine",
            ));
        }
        let name = header::HeaderName::from_bytes(k.as_bytes())
            .map_err(|_| Fault::new("INVALID_HEADER", "probe", "Invalid HTTP header name"))?;
        let mut value = header::HeaderValue::from_str(v)
            .map_err(|_| Fault::new("INVALID_HEADER", "probe", "Invalid HTTP header value"))?;
        value.set_sensitive(!public_header(k));
        builder = builder.header(name, value);
    }
    Ok(builder.header(header::ACCEPT_ENCODING, "identity"))
}
pub(crate) async fn inspect(
    client: &Client,
    source: &Source,
    cancel: &CancellationToken,
) -> Result<Probe, Fault> {
    inspect_with_headers(client, source, cancel)
        .await
        .map(|(probe, _)| probe)
}
pub(crate) async fn inspect_with_headers(
    client: &Client,
    source: &Source,
    cancel: &CancellationToken,
) -> Result<(Probe, header::HeaderMap), Fault> {
    let response = {
        let mut attempt = 0;
        loop {
            let result = tokio::select! {biased; _=cancel.cancelled()=>return Err(Fault::cancelled()), r=request(client,source)?.header(header::RANGE,"bytes=0-0").send()=>r.map_err(|e|Fault::network("probe",e))};
            match result {
                Ok(response) => break response,
                Err(fault) if fault.code == "NETWORK_ERROR" && attempt < 2 => {
                    attempt += 1;
                    tokio::select! { _=cancel.cancelled()=>return Err(Fault::cancelled()), _=tokio::time::sleep(Duration::from_millis(50 * attempt))=>{} }
                }
                Err(mut fault) => {
                    if attempt > 0 {
                        fault.attempts.push(crate::model::Attempt {
                            component: "http-probe".into(),
                            outcome: format!("{} bounded network attempts failed", attempt + 1),
                        });
                    }
                    return Err(fault);
                }
            }
        }
    };
    let content_type = text(response.headers(), header::CONTENT_TYPE).unwrap_or_default();
    if content_type.contains("text/html")
        || content_type.contains("mpegurl")
        || content_type.contains("dash+xml")
    {
        return Err(Fault::new(
            "NEEDS_EXTRACTOR",
            "probe",
            "This is a page or media manifest, not a direct file; an extractor is required.",
        ));
    }
    let (size, range) = match response.status() {
        StatusCode::PARTIAL_CONTENT => {
            let (start, end, total) = parse_range(
                text(response.headers(), header::CONTENT_RANGE)
                    .as_deref()
                    .unwrap_or(""),
            )?;
            if start != 0 || end != 0 {
                return Err(Fault::new(
                    "INVALID_RANGE",
                    "probe",
                    "Probe must return exactly byte 0",
                ));
            }
            (Some(total), true)
        }
        StatusCode::OK => (response.content_length(), false),
        StatusCode::RANGE_NOT_SATISFIABLE
            if text(response.headers(), header::CONTENT_RANGE).as_deref() == Some("bytes */0") =>
        {
            (Some(0), false)
        }
        status => return Err(status_error("probe", status)),
    };
    let raw_name = source.name.clone().unwrap_or_else(|| {
        response
            .url()
            .path_segments()
            .and_then(|mut s| s.next_back())
            .filter(|s| !s.is_empty())
            .unwrap_or("download")
            .to_string()
    });
    let name = safe_name(&raw_name)?;
    Ok((
        Probe {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            size,
            range,
            content_type: content_type.clone(),
            etag: text(response.headers(), header::ETAG).filter(|v| !v.starts_with("W/")),
            last_modified: text(response.headers(), header::LAST_MODIFIED),
            variants: vec![],
            entries: vec![],
            preview: content_type.starts_with("image/"),
        },
        response.headers().clone(),
    ))
}
pub(crate) fn text(headers: &header::HeaderMap, key: header::HeaderName) -> Option<String> {
    headers
        .get(key)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}
pub(crate) fn status_error(stage: &str, status: StatusCode) -> Fault {
    let code = match status.as_u16() {
        401 | 403 => "AUTH_REQUIRED",
        429 => "RATE_LIMITED",
        404 | 410 => "SOURCE_UNAVAILABLE",
        _ => "HTTP_ERROR",
    };
    Fault::new(code, stage, &format!("HTTP {}", status.as_u16()))
}
pub(crate) fn parse_range(value: &str) -> Result<(u64, u64, u64), Fault> {
    let parsed = (|| {
        let body = value.strip_prefix("bytes ")?;
        let (range, total) = body.split_once('/')?;
        let (start, end) = range.split_once('-')?;
        Some((
            start.parse::<u64>().ok()?,
            end.parse::<u64>().ok()?,
            total.parse::<u64>().ok()?,
        ))
    })();
    match parsed {
        Some((start, end, total)) if start <= end && end < total => Ok((start, end, total)),
        _ => Err(Fault::new(
            "INVALID_RANGE",
            "transfer",
            "Invalid or unknown Content-Range",
        )),
    }
}
pub(crate) fn safe_name(value: &str) -> Result<String, Fault> {
    let name: String = value
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if "/\\:*?\"<>|".contains(c) { '_' } else { c })
        .scan(0usize, |bytes, c| {
            *bytes += c.len_utf8();
            (*bytes <= 180).then_some(c)
        })
        .collect();
    let name = name.trim().trim_matches('.').to_string();
    if name.is_empty() {
        return Err(Fault::new(
            "INVALID_NAME",
            "probe",
            "Source filename is empty",
        ));
    }
    // Windows device basenames remain reserved even with an extension.
    let base = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && matches!(base.as_bytes()[3], b'1'..=b'9'));
    Ok(if reserved { format!("_{name}") } else { name })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn range_is_validated() {
        assert_eq!(parse_range("bytes 0-0/100").unwrap(), (0, 0, 100));
        for s in [
            "bytes 1-0/100",
            "bytes 0-100/100",
            "bytes 0-0/*",
            "bytes */0",
            "garbage",
        ] {
            assert!(parse_range(s).is_err());
        }
    }
    #[test]
    fn path_and_terminal_controls_are_removed() {
        assert_eq!(safe_name("../a\x1b/b.png").unwrap(), "_a_b.png");
        assert_eq!(safe_name("CON.txt").unwrap(), "_CON.txt");
    }
}
