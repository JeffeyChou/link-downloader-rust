use super::*;

/// Bounded, cookie-free MP4 candidate inspection; never download a full file to
/// infer its quality. The ordinary core still validates the eventual transfer.
pub(super) async fn inspect(
    client: &http::Client,
    source: &Source,
    id: &str,
    site: Site,
    cancel: &CancellationToken,
) -> Result<Value, Fault> {
    let req = http::request(client, source)?.header(reqwest::header::RANGE, "bytes=0-65535");
    let response = tokio::select! {biased; _=cancel.cancelled()=>return Err(Fault::cancelled()), r=req.send()=>r.map_err(|e|Fault::network("site",e))?};
    if !matches!(
        response.status(),
        reqwest::StatusCode::OK | reqwest::StatusCode::PARTIAL_CONTENT
    ) {
        return Err(site_fault(
            "NO_MEDIA",
            site,
            "Play candidate was unavailable",
        ));
    }
    let url = response.url().to_string();
    let size = if response.status() == reqwest::StatusCode::PARTIAL_CONTENT {
        let (start, end, total) = http::parse_range(
            http::text(response.headers(), reqwest::header::CONTENT_RANGE)
                .as_deref()
                .unwrap_or(""),
        )?;
        if start != 0 || end >= 65536 {
            return Err(site_fault(
                "SITE_CHANGED",
                site,
                "Candidate did not return the requested bounded prefix",
            ));
        }
        Some(total)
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
    let dimensions = dimensions(&prefix, 0);
    let height = dimensions.map(|(_, h)| u64::from(h));
    let mut format = video_format(id, &url, height, size);
    format["width"] = json!(dimensions.map(|(w, _)| u64::from(w)));
    format["http_headers"] = json!(source.headers);
    Ok(format)
}
pub(super) fn dimensions(bytes: &[u8], depth: usize) -> Option<(u32, u32)> {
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
