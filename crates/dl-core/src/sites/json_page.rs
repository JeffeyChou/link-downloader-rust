use super::{Site, site_fault};
use crate::model::Fault;
use serde_json::Value;

/// Read a JSON-like assignment without executing page JavaScript. Only the
/// literal atoms undefined/NaN are converted to null, never occurrences in strings.
pub(super) fn assignment(page: &str, marker: &str, site: Site) -> Result<Value, Fault> {
    let start=page.find(marker).ok_or_else(||site_fault("SITE_CHANGED",site,"Expected page metadata is missing; a challenge or site change may require browser review"))?+marker.len();
    let tail = page[start..].trim_start();
    let tail = tail.strip_prefix('=').unwrap_or(tail).trim_start();
    if !tail.starts_with('{') {
        return Err(site_fault(
            "SITE_CHANGED",
            site,
            "Expected an object in page metadata",
        ));
    }
    let mut depth = 0;
    let mut quoted = false;
    let mut escaped = false;
    let mut end = None;
    for (i, b) in tail.bytes().enumerate() {
        if quoted {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                quoted = false;
            }
            continue;
        }
        match b {
            b'"' => quoted = true,
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    end = Some(i + 1);
                    break;
                }
            }
            _ => {}
        }
        if depth > 128 {
            return Err(site_fault(
                "SITE_CHANGED",
                site,
                "Page metadata nesting limit exceeded",
            ));
        }
    }
    let raw = &tail
        [..end.ok_or_else(|| site_fault("SITE_CHANGED", site, "Page metadata is incomplete"))?];
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    quoted = false;
    escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if !quoted && (b.is_ascii_alphabetic() || b == b'_') {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &raw[start..i];
            out.push_str(if matches!(word, "undefined" | "NaN") {
                "null"
            } else {
                word
            });
            continue;
        }
        let c = raw[i..].chars().next().expect("valid string boundary");
        out.push(c);
        i += c.len_utf8();
        if quoted {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = false;
            }
        } else if c == '"' {
            quoted = true;
        }
    }
    serde_json::from_str(&out)
        .map_err(|_| site_fault("SITE_CHANGED", site, "Page metadata is not supported JSON"))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn json_only_never_executes_script() {
        let value=assignment(r#"window.__INITIAL_STATE__ = {"title":"undefined 花 { } \\\"", "empty":undefined,"n":NaN}; evil();"#,"window.__INITIAL_STATE__",Site::Xiaohongshu).unwrap();
        assert!(value["empty"].is_null());
        assert!(value["title"].as_str().unwrap().contains("undefined"));
        assert!(assignment("x = {\"n\":call()}", "x", Site::Douyin).is_err());
        assert!(assignment("x = {\"n\":\"broken}", "x", Site::Douyin).is_err());
    }
}
