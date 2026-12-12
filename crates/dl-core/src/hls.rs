//! Finite, unencrypted HLS media playlists. Fragments are ordinary native tasks.
//! Unsupported playlist features fail before any fragment download.
use crate::{
    Engine, http, media,
    model::{Fault, Source, Task},
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt},
};
use tokio_util::sync::CancellationToken;
#[derive(Clone, Serialize, Deserialize)]
struct Playlist {
    sources: Vec<Source>,
    fragmented_mp4: bool,
}
#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    streams: Vec<Playlist>,
}
fn unsupported(message: &str) -> Fault {
    Fault::new("UNSUPPORTED_TRANSPORT", "hls", message)
}
fn attribute(line: &str, key: &str) -> Option<String> {
    let mut quoted = false;
    let mut start = 0;
    for (index, c) in line
        .char_indices()
        .chain(std::iter::once((line.len(), ',')))
    {
        if c == '"' {
            quoted = !quoted;
        }
        if c == ',' && !quoted {
            let part = &line[start..index];
            if let Some((k, v)) = part.split_once('=')
                && k.trim() == key
            {
                return Some(v.trim().trim_matches('"').to_owned());
            }
            start = index + 1;
        }
    }
    None
}
fn child_source(parent: &Source, uri: &str, name: String) -> Result<Source, Fault> {
    let base = reqwest::Url::parse(&parent.url).map_err(|_| unsupported("Invalid manifest URL"))?;
    let url = base
        .join(uri)
        .map_err(|_| unsupported("Invalid fragment URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(unsupported(
            "Only HTTP(S) fragment URLs without embedded credentials are accepted",
        ));
    }
    let mut headers = parent.headers.clone();
    if base.origin() != url.origin() {
        headers.retain(|k, _| http::public_header(k));
    }
    Ok(Source {
        url: url.into(),
        name: Some(name),
        headers,
    })
}
fn parse(text: &str, parent: &Source, stream: usize) -> Result<Playlist, Fault> {
    if text.len() > 2 << 20
        || !text
            .trim_start_matches('\u{feff}')
            .trim_start()
            .starts_with("#EXTM3U")
    {
        return Err(unsupported("Expected a bounded HLS media playlist"));
    }
    let mut sources = vec![];
    let mut ended = false;
    let mut expect_uri = false;
    let mut map = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("#EXT-X-STREAM-INF") || line.starts_with("#EXT-X-MEDIA:") {
            return Err(unsupported(
                "Resolve a concrete HLS media variant rather than a master playlist",
            ));
        }
        if line.starts_with("#EXT-X-BYTERANGE")
            || line.starts_with("#EXT-X-DISCONTINUITY")
            || line.starts_with("#EXT-X-GAP")
            || line.starts_with("#EXT-X-PART:")
        {
            return Err(unsupported(
                "HLS byte ranges, gaps, discontinuities and low-latency parts are not implemented",
            ));
        }
        if line.starts_with("#EXT-X-SESSION-KEY:") {
            return Err(unsupported("Session encryption is not supported"));
        }
        if let Some(attributes) = line.strip_prefix("#EXT-X-KEY:")
            && attribute(attributes, "METHOD").as_deref() != Some("NONE")
        {
            return Err(unsupported(
                "Encrypted HLS is not supported; no decryption is attempted",
            ));
        }
        if let Some(attributes) = line.strip_prefix("#EXT-X-MAP:") {
            if map || !sources.is_empty() || attribute(attributes, "BYTERANGE").is_some() {
                return Err(unsupported(
                    "Changing or byte-ranged HLS initialization sections are not supported",
                ));
            }
            let uri = attribute(attributes, "URI")
                .ok_or_else(|| unsupported("Missing initialization URI"))?;
            sources.push(child_source(
                parent,
                &uri,
                format!("hls-{stream}-init.mp4"),
            )?);
            map = true;
        }
        if line.starts_with("#EXTINF:") {
            if expect_uri || ended {
                return Err(unsupported("Malformed HLS segment sequence"));
            }
            expect_uri = true;
        }
        if line == "#EXT-X-ENDLIST" {
            ended = true;
        }
        if !line.starts_with('#') {
            if !expect_uri || ended {
                return Err(unsupported("Unexpected HLS segment URI"));
            }
            expect_uri = false;
            if sources.len() >= 4096 {
                return Err(unsupported("HLS playlist exceeds the 4096-fragment bound"));
            }
            sources.push(child_source(
                parent,
                line,
                format!(
                    "hls-{stream}-{:05}.{}",
                    sources.len(),
                    if map { "m4s" } else { "ts" }
                ),
            )?);
        }
    }
    if !ended || expect_uri || sources.len() <= usize::from(map) {
        return Err(unsupported(
            "Only complete finite HLS playlists are accepted; no implicit live recording",
        ));
    }
    Ok(Playlist {
        sources,
        fragmented_mp4: map,
    })
}
impl Engine {
    pub(crate) async fn handoff_hls_extension(
        &self,
        source: &Source,
        index: usize,
        cancel: &CancellationToken,
    ) -> Result<&'static str, Fault> {
        Ok(
            if self
                .hls_manifest(source, index, cancel)
                .await?
                .fragmented_mp4
            {
                "mp4"
            } else {
                "ts"
            },
        )
    }
    async fn hls_manifest(
        &self,
        source: &Source,
        index: usize,
        cancel: &CancellationToken,
    ) -> Result<Playlist, Fault> {
        let response = tokio::select! {_=cancel.cancelled()=>return Err(Fault::cancelled()),r=http::request(&self.client,source)?.send()=>r.map_err(|e|Fault::network("hls",e))?};
        if !response.status().is_success() {
            return Err(http::status_error("hls", response.status()));
        }
        let final_source = child_source(
            source,
            response.url().as_str(),
            source.name.clone().unwrap_or_else(|| "playlist".into()),
        )?;
        if response.content_length().is_some_and(|n| n > 2 << 20) {
            return Err(unsupported("HLS manifest exceeds 2 MiB"));
        }
        let mut body = response.bytes_stream();
        let mut bytes = vec![];
        loop {
            let chunk = tokio::select! {_=cancel.cancelled()=>return Err(Fault::cancelled()),chunk=body.next()=>chunk};
            let Some(chunk) = chunk else { break };
            let chunk = chunk.map_err(|e| Fault::network("hls", e))?;
            if bytes.len() + chunk.len() > 2 << 20 {
                return Err(unsupported("HLS manifest exceeds 2 MiB"));
            }
            bytes.extend_from_slice(&chunk);
        }
        let text =
            std::str::from_utf8(&bytes).map_err(|_| unsupported("HLS manifest is not UTF-8"))?;
        parse(text, &final_source, index)
    }
    pub(crate) async fn hls_tracks(
        &self,
        task: &mut Task,
        cancel: &CancellationToken,
    ) -> Result<(), Fault> {
        let key = format!("hls:{}", task.id);
        let saved: Saved = if let Some(saved) = self.store.optional_document(&key)? {
            saved
        } else {
            let recipe: media::Recipe = self.store.document(&format!("media:{}", task.probe_id))?;
            let id = task.variant.as_deref().unwrap_or_default();
            let sources = recipe
                .variants
                .get(id)
                .ok_or_else(|| unsupported("Saved HLS sources missing"))?;
            let protocols = recipe
                .protocols
                .get(id)
                .ok_or_else(|| unsupported("Saved HLS protocol descriptors missing"))?;
            let mut streams = vec![];
            for (index, source) in sources.iter().enumerate() {
                streams.push(
                    if protocols
                        .get(index)
                        .is_some_and(|p| matches!(p.as_str(), "m3u8" | "m3u8_native"))
                    {
                        self.hls_manifest(source, index, cancel).await?
                    } else {
                        Playlist {
                            sources: vec![source.clone()],
                            fragmented_mp4: false,
                        }
                    },
                );
            }
            let saved = Saved { streams };
            self.store.put_document(&key, &saved)?;
            saved
        };
        let sources: Vec<_> = saved
            .streams
            .iter()
            .flat_map(|s| s.sources.iter().cloned())
            .collect();
        let files = self.acquire_inputs(task, &sources, cancel).await?;
        let mut inputs = vec![];
        let mut cursor = 0;
        for (index, stream) in saved.streams.iter().enumerate() {
            let end = cursor + stream.sources.len();
            let path = self.store.home.join("media").join(&task.id).join(format!(
                "assembled-{index}.{}",
                if stream.fragmented_mp4 { "mp4" } else { "ts" }
            ));
            if let Ok(meta) = fs::symlink_metadata(&path).await {
                if !meta.is_file() {
                    return Err(Fault::new(
                        "UNSAFE_PATH",
                        "hls",
                        "Assembly path is not a regular file",
                    ));
                }
                fs::remove_file(&path)
                    .await
                    .map_err(|e| Fault::io("hls", e))?;
            }
            let mut output = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .await
                .map_err(|e| Fault::io("hls", e))?;
            let mut buffer = vec![0; 65536];
            for input in &files[cursor..end] {
                let mut input = fs::File::open(input)
                    .await
                    .map_err(|e| Fault::io("hls", e))?;
                loop {
                    if cancel.is_cancelled() {
                        return Err(Fault::cancelled());
                    }
                    let n = input
                        .read(&mut buffer)
                        .await
                        .map_err(|e| Fault::io("hls", e))?;
                    if n == 0 {
                        break;
                    }
                    output
                        .write_all(&buffer[..n])
                        .await
                        .map_err(|e| Fault::io("hls", e))?;
                }
            }
            output.sync_all().await.map_err(|e| Fault::io("hls", e))?;
            inputs.push(path);
            cursor = end;
        }
        self.finish_media(task, &inputs, true, cancel).await
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn source() -> Source {
        let mut s = Source::url("https://example.org/v/list.m3u8".into());
        s.headers.insert("Authorization".into(), "secret".into());
        s.headers.insert("X-Api-Key".into(), "custom-secret".into());
        s
    }
    #[test]
    fn parses_ts_and_fmp4() {
        let s = parse(
            "#EXTM3U\n#EXTINF:1,\na.ts\n#EXTINF:1,\nb.ts\n#EXT-X-ENDLIST",
            &source(),
            0,
        )
        .unwrap();
        assert_eq!(s.sources.len(), 2);
        assert_eq!(s.sources[0].url, "https://example.org/v/a.ts");
        let s = parse(
            "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:1,\na.m4s\n#EXT-X-ENDLIST",
            &source(),
            1,
        )
        .unwrap();
        assert!(s.fragmented_mp4);
        assert_eq!(s.sources.len(), 2);
    }
    #[test]
    fn rejects_unsupported_before_fragments() {
        for text in [
            "#EXTM3U\n#EXTINF:1,\na.ts",
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n#EXTINF:1,\na.ts\n#EXT-X-ENDLIST",
            "#EXTM3U\n#EXT-X-BYTERANGE:10@0\n#EXTINF:1,\na.ts\n#EXT-X-ENDLIST",
        ] {
            assert!(parse(text, &source(), 0).is_err());
        }
    }
    #[test]
    fn strips_cross_origin_credentials() {
        let child = child_source(
            &source(),
            "https://cdn.example.org/a.ts",
            "segment.ts".into(),
        )
        .unwrap();
        assert!(child.headers.is_empty());
        assert!(child_source(&source(), "file:///etc/passwd", "a".into()).is_err());
    }
}
