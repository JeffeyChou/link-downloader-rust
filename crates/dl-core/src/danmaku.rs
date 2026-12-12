//! Convert Bilibili's comment track to ASS without evaluating comment content.
use crate::{Engine, model::Fault, sites::Site};
use quick_xml::{Reader, events::Event};
use reqwest::Url;
use serde_json::Value;
use std::io::Read;
use tokio_util::sync::CancellationToken;

fn error() -> Fault {
    Fault::new(
        "DANMAKU_UNAVAILABLE",
        "danmaku",
        "Bilibili did not return a usable comment track",
    )
}
fn timestamp(cs: u64) -> String {
    format!(
        "{}:{:02}:{:02}.{:02}",
        cs / 360000,
        (cs / 6000) % 60,
        (cs / 100) % 60,
        cs % 100
    )
}
fn render(xml: &str, offset: u64, until: Option<u64>) -> Result<String, Fault> {
    let mut reader = Reader::from_str(xml);
    let mut comments = Vec::new();
    loop {
        match reader.read_event().map_err(|_| error())? {
            Event::Start(e) if e.name().as_ref() == b"d" => {
                let p = e
                    .try_get_attribute("p")
                    .map_err(|_| error())?
                    .ok_or_else(error)?;
                let raw = std::str::from_utf8(&p.value).map_err(|_| error())?;
                let mut fields = raw.split(',');
                let Some(time) = fields
                    .next()
                    .and_then(|v| v.parse::<f64>().ok())
                    .filter(|t| t.is_finite() && *t >= 0. && *t <= 864000.)
                else {
                    continue;
                };
                let mode = fields.next().unwrap_or("");
                let size = fields
                    .next()
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(25)
                    .clamp(12, 32)
                    * 2;
                let rgb = fields
                    .next()
                    .and_then(|s| s.parse::<u32>().ok())
                    .unwrap_or(0xffffff);
                let start = (time * 100.).round() as u64;
                if start < offset
                    || until.is_some_and(|t| start >= t)
                    || !matches!(mode, "1" | "2" | "3" | "4" | "5" | "6")
                {
                    continue;
                }
                let text = reader.read_text(e.name()).map_err(|_| error())?;
                let plain = text.decode().map_err(|_| error())?;
                let text = quick_xml::escape::unescape(&plain).map_err(|_| error())?;
                let text: String = text
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(300)
                    .map(|c| match c {
                        '{' => '｛',
                        '}' => '｝',
                        '\\' => '＼',
                        _ => c,
                    })
                    .collect();
                if !text.trim().is_empty() {
                    comments.push((start, mode.to_owned(), size, rgb, text))
                }
                if comments.len() > 50000 {
                    return Err(error());
                }
            }
            Event::DocType(_) => return Err(error()),
            Event::Eof => break,
            _ => {}
        }
    }
    if comments.is_empty() {
        return Err(error());
    }
    comments.sort_by_key(|v| v.0);
    let mut out = String::from(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: 1920\nPlayResY: 1080\nWrapStyle: 2\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\nStyle: Default,Arial,48,&H00FFFFFF,&H00FFFFFF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,7,0,0,0,1\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
    );
    let mut rows = [0u64; 15];
    for (start, mode, size, rgb, text) in comments {
        let row = if mode == "4" {
            rows.iter().rposition(|v| *v <= start)
        } else {
            rows.iter().position(|v| *v <= start)
        };
        let Some(row) = row else { continue };
        let y = 12 + row * 68;
        let width = text.chars().count() as u32 * size;
        let (position, duration) = match mode.as_str() {
            "4" | "5" => (format!(r"\an8\pos(960,{y})"), 400),
            "6" => (format!(r"\move(-{width},{y},1920,{y})"), 800),
            _ => (format!(r"\move(1920,{y},-{width},{y})"), 800),
        };
        rows[row] = start + duration;
        let end = (start + duration).min(until.unwrap_or(u64::MAX));
        let bgr = ((rgb & 255) << 16) | (rgb & 0xff00) | ((rgb >> 16) & 255);
        out.push_str(&format!(
            "Dialogue: 0,{},{},Default,,0,0,0,,{{{}\\fs{}\\c&H{:06X}&}}{}\n",
            timestamp(start - offset),
            timestamp(end - offset),
            position,
            size,
            bgr,
            text
        ));
    }
    Ok(out)
}
pub(crate) fn bili_id(raw: &str) -> Option<(String, u64)> {
    let u = Url::parse(raw).ok()?;
    if !matches!(
        u.host_str(),
        Some("www.bilibili.com" | "bilibili.com" | "m.bilibili.com")
    ) {
        return None;
    }
    let id = u.path().strip_prefix("/video/")?.split('/').next()?;
    if !id.starts_with("BV") || !id.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let part = u
        .query_pairs()
        .find(|(k, _)| k == "p")
        .map(|(_, v)| v.parse().ok())
        .unwrap_or(Some(1))?;
    Some((id.to_owned(), part))
}
impl Engine {
    pub(crate) async fn bili_json(
        &self,
        url: Url,
        cancel: &CancellationToken,
    ) -> Result<Value, Fault> {
        if url.host_str() != Some("api.bilibili.com") || url.scheme() != "https" {
            return Err(error());
        }
        let client = reqwest::Client::builder()
            .cookie_provider(self.site_jar(Site::Bilibili)?)
            .user_agent("Mozilla/5.0 Chrome/130.0.0.0 Safari/537.36")
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(8))
            .build()
            .map_err(|e| Fault::network("bilibili", e))?;
        let response = tokio::select! {_=cancel.cancelled()=>return Err(Fault::cancelled()),r=client.get(url).header("Referer","https://www.bilibili.com/").header("Accept-Encoding","identity").send()=>r.map_err(|e|Fault::network("bilibili",e))?};
        if !response.status().is_success() {
            return Err(crate::http::status_error("bilibili", response.status()));
        }
        let bytes = crate::sites::bounded(response, 8 << 20, cancel).await?;
        let result: Value = serde_json::from_slice(&bytes).map_err(|_| error())?;
        match result["code"].as_i64() {
            Some(0) => Ok(result["data"].clone()),
            Some(-101 | -403) => Err(Fault::new(
                "AUTH_REQUIRED",
                "bilibili",
                "Sign in with the owner of this list",
            )),
            _ => Err(error()),
        }
    }
    pub(crate) async fn bili_cid(
        &self,
        url: &str,
        cancel: &CancellationToken,
    ) -> Result<u64, Fault> {
        let (id, page) = bili_id(url).ok_or_else(error)?;
        let u =
            Url::parse_with_params("https://api.bilibili.com/x/player/pagelist", [("bvid", id)])
                .unwrap();
        let data = self.bili_json(u, cancel).await?;
        data.as_array()
            .and_then(|a| a.iter().find(|p| p["page"] == page))
            .and_then(|p| p["cid"].as_u64())
            .ok_or_else(error)
    }
    pub async fn danmaku_ass(
        &self,
        url: &str,
        offset: u64,
        end: Option<u64>,
        cancel: &CancellationToken,
    ) -> Result<String, Fault> {
        let cid = self.bili_cid(url, cancel).await?;
        let req = crate::model::Source::url(format!("https://comment.bilibili.com/{cid}.xml"));
        let response = tokio::select! {_=cancel.cancelled()=>return Err(Fault::cancelled()),r=crate::http::request(&self.client,&req)?.send()=>r.map_err(|e|Fault::network("danmaku",e))?};
        if !response.status().is_success() {
            return Err(error());
        }
        let bytes = crate::sites::bounded(response, 8 << 20, cancel).await?;
        let mut decoded = String::new();
        let reader: Box<dyn Read> = if bytes.starts_with(&[31, 139]) {
            Box::new(flate2::read::GzDecoder::new(&bytes[..]))
        } else if bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'<') {
            Box::new(&bytes[..])
        } else {
            Box::new(flate2::read::DeflateDecoder::new(&bytes[..]))
        };
        reader
            .take((16 << 20) + 1)
            .read_to_string(&mut decoded)
            .map_err(|_| error())?;
        if decoded.len() > 16 << 20 {
            return Err(error());
        }
        render(&decoded, offset, end)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comment_time_style_and_escaping() {
        let ass = render(
            r#"<i><d p="1,4,25,255">early</d><d p="4.25,1,25,16711680">{a}&amp;b</d></i>"#,
            400,
            Some(600),
        )
        .unwrap();
        assert!(
            ass.contains("0:00:00.25,0:00:02.00")
                && ass.contains("｛a｝&b")
                && ass.contains("0000FF")
                && !ass.contains("early")
        );
    }
}
