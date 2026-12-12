//! Explicit, cookie-free discovery of HTML media tags and embedded player URLs.
use crate::{
    Engine, http,
    model::{Fault, Probe, Source},
    sites,
};
use regex::Regex;
use reqwest::Url;
use std::collections::HashSet;
use tokio_util::sync::CancellationToken;
fn assets(page: &Url, text: &str) -> Vec<Source> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    let text = text
        .replace(r"\/", "/")
        .replace(r"\u0026", "&")
        .replace("&amp;", "&");
    let tags = Regex::new(
        r#"(?is)<(?:video|audio|source)\b[^>]{0,4096}?\bsrc\s*=\s*["']([^"'<>\s]+)["']"#,
    )
    .unwrap();
    let player=Regex::new(r#"(?i)["']((?:https?://|//|/|\./)[^\s"'<>]+?\.(?:mp4|webm|m4a|mp3|ogg|m3u8)(?:\?[^"'<>\s]*)?)["']"#).unwrap();
    for m in tags.captures_iter(&text).chain(player.captures_iter(&text)) {
        let Ok(mut url) = page.join(&m[1]) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https")
            || (page.scheme() == "https" && url.scheme() != "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.as_str().len() > 16384
        {
            continue;
        }
        if page.origin() != url.origin()
            && url.domain().is_none_or(|d| {
                !d.contains('.') || d.ends_with(".local") || d.ends_with(".localhost")
            })
        {
            continue;
        }
        url.set_fragment(None);
        if !seen.insert(url.clone()) {
            continue;
        }
        let ext = url
            .path()
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let ext = match ext.as_str() {
            "m3u8" => "ts",
            "webm" | "mp4" | "m4a" | "mp3" | "ogg" => &ext,
            _ => "mp4",
        };
        let mut source = Source::url(url.to_string());
        source.name = Some(format!("media-{:03}.{ext}", found.len() + 1));
        source.headers.insert(
            "Referer".into(),
            format!("{}/", page.origin().ascii_serialization()),
        );
        found.push(source);
        if found.len() >= 200 {
            break;
        }
    }
    found
}
impl Engine {
    pub async fn discover_media(
        &self,
        page: &Source,
        cancel: CancellationToken,
    ) -> Result<Probe, Fault> {
        if !page.headers.is_empty() {
            return Err(Fault::new(
                "COOKIE_SCOPE",
                "discovery",
                "Use a public page without caller credentials",
            ));
        }
        let req = http::request(&self.client, page)?;
        let r = tokio::select! {_=cancel.cancelled()=>return Err(Fault::cancelled()),r=req.send()=>r.map_err(|e|Fault::network("discovery",e))?};
        if !r.status().is_success() {
            return Err(http::status_error("discovery", r.status()));
        }
        let url = r.url().clone();
        let data = sites::bounded(r, 4 << 20, &cancel).await?;
        let mut files = assets(&url, &String::from_utf8_lossy(&data));
        if files.is_empty() {
            let rendered = self.rendered_media(&url, &cancel).await?;
            let markup = rendered
                .iter()
                .filter(|s| !s.contains(['"', '<', '>']))
                .map(|s| format!(r#"<source src="{s}">"#))
                .collect::<String>();
            files = assets(&url, &markup);
        }
        if files.is_empty() {
            return Err(Fault::new(
                "NO_MEDIA",
                "discovery",
                "No public video, audio, source or player URLs in page markup",
            ));
        }
        self.register_collection_from(url.host_str().unwrap_or("media"), files, Some(page))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filter_and_resolve() {
        let list = assets(
            &Url::parse("https://example.org/index").unwrap(),
            r#"<video src="/v.mp4"></video><source src="/v.mp4"><audio src="file:///secret"><script>{"url":"https:\/\/cdn.test\/p.m3u8?x=1&amp;y=2"}</script>"#,
        );
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].url, "https://cdn.test/p.m3u8?x=1&y=2");
    }
}
