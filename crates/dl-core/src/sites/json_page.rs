use super::{Site, site_fault};
use crate::model::Fault;
use serde_json::Value;

/// Read a JSON-like assignment without executing page JavaScript. Only the
/// literal atoms undefined/NaN become null and the exact empty `new Map([])`
/// serialization becomes {}. No constructor is executed, and strings are untouched.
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
            if word == "new" && raw[i..].starts_with(" Map([])") {
                out.push_str("{}");
                i += " Map([])".len();
                continue;
            }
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
/// Parse a JSON data script, optionally URI-encoded. This is not JavaScript
/// evaluation or form decoding: literal '+' characters stay '+'.
pub(super) fn data_script(page: &str, id: &str, site: Site) -> Result<Value, Fault> {
    let missing = || {
        site_fault(
            "SITE_CHANGED",
            site,
            "Expected desktop data script is missing; browser guest cookies may be needed, which does not imply account login",
        )
    };
    let double = format!("id=\"{id}\"");
    let single = format!("id='{id}'");
    let raw = page
        .split("<script")
        .skip(1)
        .find_map(|script| {
            let (attributes, body) = script.split_once('>')?;
            if !attributes
                .split_ascii_whitespace()
                .any(|attribute| attribute == double || attribute == single)
            {
                return None;
            }
            body.split_once("</script>").map(|(data, _)| data.trim())
        })
        .ok_or_else(missing)?;
    let malformed = || {
        site_fault(
            "SITE_CHANGED",
            site,
            "Desktop data script is not supported JSON",
        )
    };
    if raw.starts_with('{') || raw.starts_with('[') {
        return serde_json::from_str(raw).map_err(|_| malformed());
    }
    let mut decoded = Vec::with_capacity(raw.len());
    let mut bytes = raw.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = bytes
                .next()
                .and_then(|b| (b as char).to_digit(16))
                .ok_or_else(malformed)?;
            let low = bytes
                .next()
                .and_then(|b| (b as char).to_digit(16))
                .ok_or_else(malformed)?;
            decoded.push((high * 16 + low) as u8);
        } else {
            decoded.push(byte);
        }
    }
    serde_json::from_slice(&decoded).map_err(|_| malformed())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uri_encoded_data_is_json_not_javascript_or_form_data() {
        let page = r#"<script id="RENDER_DATA" type="application/json">%7B%22value%22%3A%22a%2Bb+c%22%7D</script>"#;
        assert_eq!(
            data_script(page, "RENDER_DATA", Site::Douyin).unwrap()["value"],
            "a+b+c"
        );
        for content in ["%xx", "%7", "call()", "{};call()"] {
            assert!(
                data_script(
                    &format!("<script id='RENDER_DATA'>{content}</script>"),
                    "RENDER_DATA",
                    Site::Douyin
                )
                .is_err()
            );
        }
        assert!(
            data_script(
                "<script data-id='RENDER_DATA'>{}</script>",
                "RENDER_DATA",
                Site::Douyin
            )
            .is_err()
        );
    }
    #[test]
    fn json_only_never_executes_script() {
        let value=assignment(r#"window.__INITIAL_STATE__ = {"title":"undefined 花 { } \\\"", "empty":undefined,"n":NaN}; evil();"#,"window.__INITIAL_STATE__",Site::Xiaohongshu).unwrap();
        assert!(value["empty"].is_null());
        assert!(value["title"].as_str().unwrap().contains("undefined"));
        assert!(assignment("x = {\"n\":call()}", "x", Site::Douyin).is_err());
        let map = assignment(
            r#"x={"cache":new Map([]),"title":"new Map([])"}"#,
            "x",
            Site::Xiaohongshu,
        )
        .unwrap();
        assert_eq!(map["cache"], serde_json::json!({}));
        assert_eq!(map["title"], "new Map([])");
        assert!(
            assignment(
                r#"x={"cache":new Map([["key",call()]])}"#,
                "x",
                Site::Xiaohongshu
            )
            .is_err()
        );
        assert!(assignment("x = {\"n\":\"broken}", "x", Site::Douyin).is_err());
    }
}
