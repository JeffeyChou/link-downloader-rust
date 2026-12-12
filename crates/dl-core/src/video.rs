//! Gopeed displays lazy playlist entries. Only starting an entry resolves its
//! tracks. Persistent records contain the page identity, never a local path.
use crate::{
    Engine,
    danmaku::bili_id,
    http, media,
    model::{Fault, Options, Probe, Quality, Source},
    sites,
};
use futures_util::{StreamExt, stream};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

#[derive(Serialize, Deserialize, Clone, Copy)]
pub struct Clip {
    pub start: u64,
    pub end: u64,
}
impl Clip {
    pub fn parse(s: &str) -> Result<Self, Fault> {
        fn seconds(s: &str) -> Option<u64> {
            if s.split(':').count() > 3 {
                return None;
            }
            let mut t = 0u64;
            for (n, v) in s.split(':').enumerate() {
                let v = v.parse::<u64>().ok()?;
                if n > 0 && v >= 60 {
                    return None;
                }
                t = t.checked_mul(60)?.checked_add(v)?;
            }
            Some(t)
        }
        let invalid = || {
            Fault::new(
                "INVALID_ARGUMENT",
                "clip",
                "Use 00:15-01:30 or 15-90 for a video clip",
            )
        };
        let (a, b) = s.split_once('-').ok_or_else(invalid)?;
        let start = seconds(a.trim()).ok_or_else(invalid)?;
        let end = seconds(b.trim()).ok_or_else(invalid)?;
        if start >= end || end > 864000 {
            return Err(invalid());
        }
        Ok(Self { start, end })
    }
}
#[derive(Serialize, Deserialize)]
struct Entry {
    source: Source,
    quality: Quality,
    clip: Option<Clip>,
    ass: bool,
}
pub struct VideoChoice {
    pub name: String,
    pub id: String,
    pub key: String,
}
pub struct Inputs {
    pub tracks: Vec<Source>,
    pub sizes: Vec<Option<u64>>,
    pub clip: Option<Clip>,
    pub audio: bool,
    pub ffmpeg: std::path::PathBuf,
}
fn bad() -> Fault {
    Fault::new("NOT_FOUND", "video", "Unknown selection")
}
fn name(prefix: &str, title: &str, ext: &str) -> Result<String, Fault> {
    let safe = http::safe_name(title)?;
    let mut n = safe.len().min(100 - prefix.len() - ext.len());
    while !safe.is_char_boundary(n) {
        n -= 1
    }
    Ok(format!("{prefix}{}{ext}", &safe[..n]))
}
impl Engine {
    pub(crate) async fn bili_collection(
        &self,
        source: &Source,
        cancel: &CancellationToken,
    ) -> Result<Option<Probe>, Fault> {
        let Ok(url) = Url::parse(&source.url) else {
            return Ok(None);
        };
        if sites::login_site(&source.url) != Some("bilibili") || !source.headers.is_empty() {
            return Ok(None);
        }
        let mut items = vec![];
        let title;
        if let Some((bvid, _)) = bili_id(&source.url) {
            if url.query_pairs().any(|(k, _)| k == "p") {
                return Ok(None);
            }
            let u = Url::parse_with_params(
                "https://api.bilibili.com/x/player/pagelist",
                [("bvid", &bvid)],
            )
            .unwrap();
            let data = self.bili_json(u, cancel).await?;
            let Some(parts) = data.as_array().filter(|a| a.len() > 1) else {
                return Ok(None);
            };
            title = format!("Bilibili {bvid}");
            for p in parts.iter().take(200) {
                if let Some(page) = p["page"].as_u64() {
                    items.push(json!({"url":format!("https://www.bilibili.com/video/{bvid}?p={page}"),"title":p["part"]}));
                }
            }
        } else {
            let fid = url
                .query_pairs()
                .find(|(k, _)| k == "fid")
                .map(|(_, v)| v.into_owned())
                .or_else(|| {
                    url.path()
                        .strip_prefix("/medialist/detail/ml")
                        .map(|s| s.trim_end_matches('/').to_string())
                });
            let Some(fid) = fid.filter(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
            else {
                return Ok(None);
            };
            let mut label = "Bilibili 收藏夹".to_string();
            for page in 1..=10 {
                let u = Url::parse_with_params(
                    "https://api.bilibili.com/x/v3/fav/resource/list",
                    [
                        ("media_id", &fid[..]),
                        ("ps", "20"),
                        ("pn", &page.to_string()),
                    ],
                )
                .unwrap();
                let data = self.bili_json(u, cancel).await?;
                if let Some(t) = data["info"]["title"].as_str() {
                    label = t.to_owned()
                }
                let Some(rows) = data["medias"].as_array() else {
                    break;
                };
                for row in rows {
                    if let Some(bv) = row["bvid"].as_str().filter(|b| {
                        b.starts_with("BV") && b.bytes().all(|c| c.is_ascii_alphanumeric())
                    }) {
                        items.push(json!({"url":format!("https://www.bilibili.com/video/{bv}"),"title":row["title"]}))
                    }
                }
                if data["has_more"] != true || rows.is_empty() {
                    break;
                }
            }
            title = label;
        }
        if items.is_empty() {
            return Ok(None);
        }
        let (probe, recipe) = media::parse(&json!({"title":title,"entries":items}), source)?;
        self.store
            .put_document(&format!("media:{}", probe.id), &recipe)?;
        self.store.put_probe(&probe, source)?;
        Ok(Some(probe))
    }
    pub fn video_choices(
        &self,
        probe: &Probe,
        quality: Quality,
        clip: Option<Clip>,
        ass: bool,
    ) -> Result<Vec<VideoChoice>, Fault> {
        let (_, page) = self.store.probe(&probe.id)?;
        let mut items = vec![];
        if probe.entries.is_empty() {
            if clip.is_some() {
                items.push((String::new(), probe.name.clone(), page.clone(), false))
            }
            if ass && bili_id(&page.url).is_some() {
                items.push((String::new(), probe.name.clone(), page, true))
            }
        } else {
            let recipe: media::Recipe = self.store.document(&format!("media:{}", probe.id))?;
            for (i, e) in probe.entries.iter().enumerate() {
                let Some(src) = recipe.entries.get(&e.id).filter(|s| s.name.is_none()) else {
                    continue;
                };
                let prefix = format!("{:03} ", i + 1);
                let mut src = src.clone();
                if let Ok(mut u) = Url::parse(&src.url)
                    && sites::login_site(&src.url) == Some("youtube")
                    && u.path() == "/watch"
                {
                    let params: Vec<_> = u
                        .query_pairs()
                        .filter(|(k, _)| k != "list" && k != "index")
                        .map(|(k, v)| (k.into_owned(), v.into_owned()))
                        .collect();
                    u.set_query(None);
                    u.query_pairs_mut().extend_pairs(params);
                    src.url = u.to_string();
                }
                items.push((prefix.clone(), e.title.clone(), src.clone(), false));
                if ass && bili_id(&src.url).is_some() {
                    items.push((prefix, e.title.clone(), src, true))
                }
            }
        }
        let mut records = Vec::new();
        let mut choices = Vec::new();
        for (prefix, title, source, ass) in items {
            let id = uuid::Uuid::new_v4().to_string();
            let key = uuid::Uuid::new_v4().simple().to_string();
            let suffix = if ass {
                ".ass"
            } else if quality == Quality::Audio {
                ".m4a"
            } else {
                ".mp4"
            };
            let prefix = clip.map_or(prefix.clone(), |c| {
                format!("{prefix}{}-{} ", c.start, c.end)
            });
            choices.push(VideoChoice {
                name: name(&prefix, &title, suffix)?,
                id: id.clone(),
                key: key.clone(),
            });
            records.push((
                format!("gopeed-video:{id}"),
                (
                    key,
                    Entry {
                        source,
                        clip,
                        ass,
                        quality,
                    },
                ),
            ));
        }
        self.store.put_documents(&records)?;
        Ok(choices)
    }
    fn selection(&self, id: &str, key: &str) -> Result<Entry, Fault> {
        let (saved, entry): (String, Entry) = self
            .store
            .optional_document(&format!("gopeed-video:{id}"))?
            .ok_or_else(bad)?;
        if saved != key {
            return Err(bad());
        }
        Ok(entry)
    }
    pub fn video_login_site(&self, id: &str, key: &str) -> Result<Option<&'static str>, Fault> {
        Ok(sites::login_site(&self.selection(id, key)?.source.url))
    }
    pub fn video_kind(&self, id: &str, key: &str) -> Result<bool, Fault> {
        Ok(self.selection(id, key)?.ass)
    }
    pub async fn media_range(
        &self,
        source: &Source,
        range: &str,
        size: Option<u64>,
    ) -> Result<reqwest::Response, Fault> {
        let invalid = || Fault::new("INVALID_RANGE", "video", "Invalid media response range");
        let (from, to) = range
            .strip_prefix("bytes=")
            .and_then(|s| s.split_once('-'))
            .ok_or_else(invalid)?;
        let start = from.parse::<u64>().map_err(|_| invalid())?;
        let stop = if to.is_empty() {
            None
        } else {
            Some(to.parse::<u64>().map_err(|_| invalid())?)
        };
        let range = match size {
            Some(n) if n > 0 && stop.is_none() => format!("bytes={start}-{}", n - 1),
            _ => range.to_string(),
        };
        let response = http::request(&self.client, source)?
            .header("Range", range)
            .send()
            .await
            .map_err(|e| Fault::network("video", e))?;
        if response.status().as_u16() == 206 {
            let (a, b, total) = http::parse_range(
                response
                    .headers()
                    .get("content-range")
                    .and_then(|h| h.to_str().ok())
                    .ok_or_else(invalid)?,
            )?;
            if size.is_some_and(|n| n != total)
                || a != start
                || b != stop.unwrap_or(total - 1).min(total - 1)
                || response.content_length().is_some_and(|n| n != b - a + 1)
            {
                return Err(invalid());
            }
        } else if response.status().as_u16() != 200 || start != 0 || stop.is_some() {
            return Err(invalid());
        }
        Ok(response)
    }
    pub async fn video_ass(
        &self,
        id: &str,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<String, Fault> {
        let entry = self.selection(id, key)?;
        if !entry.ass {
            return Err(bad());
        }
        self.danmaku_ass(
            &entry.source.url,
            entry.clip.map_or(0, |c| c.start * 100),
            entry.clip.map(|c| c.end * 100),
            cancel,
        )
        .await
    }
    pub async fn video_inputs(
        &self,
        id: &str,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<Inputs, Fault> {
        let e = self.selection(id, key)?;
        if e.ass {
            return Err(bad());
        }
        let mut source = e.source;
        // A favorites entry can itself contain parts. A direct favorite
        // denotes its first part; opening that video's URL lists every part.
        if bili_id(&source.url).is_some() {
            let mut u = Url::parse(&source.url).map_err(|_| bad())?;
            if !u.query_pairs().any(|(k, _)| k == "p") {
                u.query_pairs_mut().append_pair("p", "1");
                source.url = u.into();
            }
        }
        let mut probe = self.probe(source.clone(), cancel.clone()).await?;
        let mut tracks = if probe.variants.is_empty() && probe.entries.is_empty() {
            vec![self.store.probe(&probe.id)?.1]
        } else {
            probe.variants.retain(|v| v.native_http);
            let opts = Options {
                quality: e.quality,
                allow_unknown: true,
                max_bytes: u64::MAX,
                ..Options::default()
            };
            let v = media::select(&probe, &opts)?;
            let recipe: media::Recipe = self.store.document(&format!("media:{}", probe.id))?;
            recipe
                .variants
                .get(&v.id)
                .filter(|t| !t.is_empty() && t.len() <= 2)
                .cloned()
                .ok_or_else(bad)?
        };
        self.choose_cdn(&source, &mut tracks, cancel).await;
        let mut sizes = Vec::new();
        for track in &tracks {
            let p = http::inspect(&self.client, track, cancel).await?;
            sizes.push(p.size.filter(|_| p.range));
        }
        Ok(Inputs {
            sizes,
            tracks,
            clip: e.clip,
            audio: e.quality == Quality::Audio,
            ffmpeg: self.tools.ffmpeg.clone(),
        })
    }
    // Compare only provider-advertised replicas of the exact selected track.
    pub(crate) async fn choose_cdn(
        &self,
        page: &Source,
        tracks: &mut [Source],
        cancel: &CancellationToken,
    ) {
        let Some((id, _)) = bili_id(&page.url) else {
            return;
        };
        let race = async {
            let cid = self.bili_cid(&page.url, cancel).await?;
            let u = Url::parse_with_params(
                "https://api.bilibili.com/x/player/playurl",
                [
                    ("bvid", id.as_str()),
                    ("cid", &cid.to_string()),
                    ("fnval", "4048"),
                    ("qn", "127"),
                    ("fourk", "1"),
                ],
            )
            .unwrap();
            let data = self.bili_json(u, cancel).await?;
            for track in tracks {
                let Ok(original) = Url::parse(&track.url) else {
                    continue;
                };
                let rows = ["audio", "video"]
                    .iter()
                    .filter_map(|kind| data["dash"][*kind].as_array())
                    .flatten();
                let Some(row) = rows.into_iter().find(|r| {
                    r["baseUrl"]
                        .as_str()
                        .or(r["base_url"].as_str())
                        .and_then(|s| Url::parse(s).ok())
                        .is_some_and(|u| u.path() == original.path())
                }) else {
                    continue;
                };
                let mut urls = vec![track.url.clone()];
                for raw in std::iter::once(&row["baseUrl"])
                    .chain(
                        row["backupUrl"]
                            .as_array()
                            .or(row["backup_url"].as_array())
                            .into_iter()
                            .flatten(),
                    )
                    .filter_map(Value::as_str)
                {
                    if let Ok(u) = Url::parse(raw)
                        && u.scheme() == "https"
                        && u.username().is_empty()
                        && u.password().is_none()
                        && u.port().is_none()
                        && u.path() == original.path()
                        && u.host_str().is_some_and(|h| {
                            h.ends_with(".bilivideo.com")
                                || h.ends_with(".bilivideo.cn")
                                || h.ends_with(".akamaized.net")
                        })
                        && !urls.iter().any(|s| s == raw)
                    {
                        urls.push(raw.to_owned())
                    }
                }
                if urls.len() > 1 {
                    self.fastest(track, urls, cancel).await
                }
            }
            Ok::<(), Fault>(())
        };
        let _ = tokio::time::timeout(Duration::from_secs(5), race).await;
    }
    async fn fastest(&self, track: &mut Source, urls: Vec<String>, cancel: &CancellationToken) {
        if track.headers.keys().any(|k| {
            !http::public_header(k)
                && !k.eq_ignore_ascii_case("referer")
                && !k.eq_ignore_ascii_case("origin")
        }) {
            return;
        }
        let results: Vec<_> = stream::iter(urls.into_iter().take(4).map(|url| {
            let mut source = track.clone();
            source.url = url.clone();
            async move {
                let begin = Instant::now();
                let mut r = http::request(&self.client, &source)
                    .ok()?
                    .header("Range", "bytes=0-65535")
                    .send()
                    .await
                    .ok()?;
                if r.status().as_u16() != 206 {
                    return None;
                }
                let (a, b, size) =
                    http::parse_range(r.headers().get("content-range")?.to_str().ok()?).ok()?;
                if a != 0 || b != 65535.min(size - 1) {
                    return None;
                }
                let mut bytes = Vec::new();
                while let Some(chunk) = r.chunk().await.ok()? {
                    if bytes.len() + chunk.len() > 65536 || cancel.is_cancelled() {
                        return None;
                    }
                    bytes.extend_from_slice(&chunk)
                }
                (bytes.len() == b as usize + 1).then(|| (url, begin.elapsed(), size, bytes))
            }
        }))
        .buffered(4)
        .collect()
        .await;
        let Some((_, _, total, prefix)) = results.first().and_then(Option::as_ref) else {
            return;
        };
        if let Some((best, ..)) = results
            .iter()
            .flatten()
            .filter(|(_, _, s, b)| s == total && b == prefix)
            .min_by_key(|(_, time, ..)| *time)
        {
            track.url = best.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clip_bounds_and_numbered_names() {
        let clip = Clip::parse("1:02:03-1:02:10").unwrap();
        assert_eq!((clip.start, clip.end), (3723, 3730));
        for invalid in [
            "1-1",
            "15-2",
            "0-00:61",
            "1s-10s",
            "-5",
            "0-18446744073709551615",
        ] {
            assert!(Clip::parse(invalid).is_err());
        }
        let n = name("004 ", "片段".repeat(90).as_str(), ".mp4").unwrap();
        assert!(n.starts_with("004 ") && n.ends_with(".mp4") && n.len() <= 100);
    }
    #[tokio::test]
    async fn speed_selection_refuses_a_faster_different_replica() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let tmp = tempfile::tempdir().unwrap();
        let engine = Engine::open(tmp.path()).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut workers = tokio::task::JoinSet::new();
            for _ in 0..3 {
                let (mut socket, _) = listener.accept().await.unwrap();
                workers.spawn(async move{
                    let mut b=[0;4096];let n=socket.read(&mut b).await.unwrap();
                    let request=String::from_utf8_lossy(&b[..n]);
                    assert!(request.to_lowercase().contains("range: bytes=0-65535"));
                    let (delay,data)=if request.contains("/original "){(180,"abc")}else if request.contains("/alternate "){(30,"abc")}else{(0,"bad")};
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    socket.write_all(format!("HTTP/1.1 206 Partial Content\r\nContent-Length: 3\r\nContent-Range: bytes 0-2/3\r\nConnection: close\r\n\r\n{data}").as_bytes()).await.unwrap();
                });
            }
            while let Some(result) = workers.join_next().await {
                result.unwrap();
            }
        });
        let mut track = Source::url(format!("{endpoint}/original"));
        engine
            .fastest(
                &mut track,
                ["original", "bad", "alternate"]
                    .map(|p| format!("{endpoint}/{p}"))
                    .to_vec(),
                &CancellationToken::new(),
            )
            .await;
        assert_eq!(track.url, format!("{endpoint}/alternate"));
        server.await.unwrap();
    }
}
