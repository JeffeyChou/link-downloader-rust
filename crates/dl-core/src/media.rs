use crate::{
    http,
    model::{Entry, Fault, Options, Probe, Quality, Source, Variant},
    process,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
pub struct Tools {
    pub yt_dlp: PathBuf,
    pub ffmpeg: PathBuf,
}
/// A release can install tools for just this profile. Explicit overrides win.
/// Never search a download directory (including the Windows working directory).
pub fn managed_tool(home: &Path, name: &str) -> PathBuf {
    let version = match name {
        "yt-dlp" => "2026.12.06",
        // The Linux FFmpegBin 9.1 binaries require glibc 2.43. Support Ubuntu 24.04.
        "ffmpeg" if cfg!(target_os = "linux") => "9.0.2",
        "ffmpeg" => "9.1",
        _ => unreachable!("unknown managed tool"),
    };
    home.join("tools")
        .join(format!("{name}-{version}"))
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}
impl Tools {
    pub fn for_home(home: &Path) -> Self {
        fn resolve(home: &Path, key: &str, name: &str) -> PathBuf {
            if let Some(path) = std::env::var_os(key) {
                return path.into();
            }
            let private = managed_tool(home, name);
            if private.is_file() {
                return private;
            }
            let exe = private.file_name().unwrap();
            let path = std::env::var_os("PATH").unwrap_or_default();
            let mut dirs: Vec<_> = std::env::split_paths(&path)
                .filter(|p| p.is_absolute())
                .collect();
            if cfg!(target_os = "macos") {
                dirs.extend([
                    PathBuf::from("/opt/homebrew/bin"),
                    PathBuf::from("/usr/local/bin"),
                ]);
            }
            dirs.into_iter()
                .map(|p| p.join(exe))
                .find(|p| p.is_file())
                .unwrap_or(private)
        }
        Self {
            yt_dlp: resolve(home, "DL_YTDLP", "yt-dlp"),
            ffmpeg: resolve(home, "DL_FFMPEG", "ffmpeg"),
        }
    }
}
impl Default for Tools {
    fn default() -> Self {
        Self {
            yt_dlp: std::env::var_os("DL_YTDLP")
                .unwrap_or_else(|| "yt-dlp".into())
                .into(),
            ffmpeg: std::env::var_os("DL_FFMPEG")
                .unwrap_or_else(|| "ffmpeg".into())
                .into(),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Recipe {
    pub variants: BTreeMap<String, Vec<Source>>,
    #[serde(default)]
    pub protocols: BTreeMap<String, Vec<String>>,
    pub entries: BTreeMap<String, Source>,
    pub thumbnail: Option<Source>,
}
fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}
fn codec(value: &Value, key: &str) -> bool {
    string(value, key).is_some_and(|v| v != "none")
}
fn size(value: &Value) -> Option<u64> {
    value
        .get("filesize")
        .and_then(Value::as_u64)
        .or_else(|| value.get("filesize_approx").and_then(Value::as_u64))
}
fn extension(value: &Value) -> String {
    string(value, "ext")
        .unwrap_or("bin")
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(10)
        .collect()
}
fn native(value: &Value) -> bool {
    matches!(string(value, "protocol"), None | Some("http" | "https"))
        && string(value, "url")
            .is_some_and(|u| u.starts_with("https://") || u.starts_with("http://"))
}
fn headers(value: &Value) -> BTreeMap<String, String> {
    value
        .get("http_headers")
        .and_then(Value::as_object)
        .map(|h| {
            h.iter()
                .filter_map(|(k, v)| {
                    if matches!(
                        k.to_ascii_lowercase().as_str(),
                        "host" | "range" | "if-range" | "content-length" | "accept-encoding"
                    ) {
                        None
                    } else {
                        v.as_str().map(|v| (k.clone(), v.to_owned()))
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}
fn source(format: &Value, root: &Value, name: String) -> Option<Source> {
    let mut h = headers(root);
    h.extend(headers(format));
    Some(Source {
        url: string(format, "url")?.into(),
        name: Some(name),
        headers: h,
    })
}
fn stable_id(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))[..20].to_owned()
}
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

pub(crate) async fn inspect(
    engine: &crate::Engine,
    source: &Source,
    cancel: &CancellationToken,
) -> Result<(Probe, Recipe), Fault> {
    // yt-dlp's --add-headers applies globally, not just to the original origin.
    // Do not export caller credentials into requests to extractor-selected hosts.
    if source.headers.keys().any(|key| {
        !matches!(
            key.to_ascii_lowercase().as_str(),
            "user-agent" | "accept" | "accept-language"
        )
    }) {
        return Err(Fault::new(
            "EXTRACTOR_HEADER_SCOPE",
            "extract",
            "Standalone extraction accepts only User-Agent/Accept/Accept-Language overrides; use scoped authentication or register a direct HTTP source for other headers",
        ));
    }
    let mut config = tempfile::NamedTempFile::new().map_err(|e| Fault::io("extract", e))?;
    for (k, v) in &source.headers {
        if k.chars().chain(v.chars()).any(char::is_control) {
            return Err(Fault::new(
                "INVALID_HEADER",
                "extract",
                "Control characters are forbidden in extractor headers",
            ));
        }
        writeln!(config, "--add-headers {}", quote(&format!("{k}: {v}")))
            .map_err(|e| Fault::io("extract", e))?;
    }
    config.flush().map_err(|e| Fault::io("extract", e))?;
    let cookies = engine.extractor_cookie_file(source)?;
    let mut args: Vec<OsString> = vec![
        "--ignore-config".into(),
        "--config-locations".into(),
        config.path().into(),
        "--dump-single-json".into(),
        "--skip-download".into(),
        "--flat-playlist".into(),
        "--playlist-end".into(),
        "200".into(),
        "--no-progress".into(),
        "--no-warnings".into(),
        "--quiet".into(),
        "--batch-file".into(),
        "-".into(),
    ];
    if let Some(file) = &cookies {
        args.extend(["--cookies".into(), file.path().into()]);
    }
    let output = process::run(
        engine.tools.yt_dlp.as_os_str(),
        &args,
        format!("{}\n", source.url).as_bytes(),
        cancel,
        Duration::from_secs(120),
    )
    .await?;
    if !output.success {
        let msg = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
        if crate::sites::login_site(&source.url).is_some()
            && [
                "login required",
                "sign in to confirm",
                "log in to",
                "login is required",
                "requires authentication",
                "use --cookies",
            ]
            .iter()
            .any(|part| msg.contains(part))
        {
            return Err(Fault::new(
                "AUTH_REQUIRED",
                "extract",
                "This site requests an authorized login",
            ));
        }
        if cookies.is_some() {
            return Err(Fault::new(
                "EXTRACTOR_FAILED",
                "extract",
                "Extraction failed with the scoped login",
            ));
        }
        let mut secrets: Vec<&str> = source.headers.values().map(String::as_str).collect();
        secrets.push(&source.url);
        return Err(Fault::new(
            "EXTRACTOR_FAILED",
            "extract",
            "yt-dlp could not resolve this source",
        )
        .cause(process::diagnostic(&output.stderr, &secrets)));
    }
    let value: Value = serde_json::from_slice(&output.stdout).map_err(|_| {
        Fault::new(
            "EXTRACTOR_PROTOCOL",
            "extract",
            "yt-dlp returned invalid JSON",
        )
    })?;
    let (probe, mut recipe) = parse(&value, source)?;
    if cookies.is_some() {
        // The scoped cookie file is exclusively a metadata input. Strip
        // extractor-returned private headers before persisting CDN requests.
        for asset in recipe
            .variants
            .values_mut()
            .flatten()
            .chain(recipe.thumbnail.iter_mut())
            .chain(recipe.entries.values_mut())
        {
            asset.headers.retain(|name, _| {
                http::public_header(name)
                    || name.eq_ignore_ascii_case("referer")
                    || name.eq_ignore_ascii_case("origin")
            });
        }
    }
    Ok((probe, recipe))
}
pub(crate) fn parse(value: &Value, original: &Source) -> Result<(Probe, Recipe), Fault> {
    let title = http::safe_name(string(value, "title").unwrap_or("media"))?;
    let mut probe = Probe {
        id: uuid::Uuid::new_v4().to_string(),
        name: title.clone(),
        size: None,
        range: false,
        content_type: "application/x-dl-media".into(),
        etag: None,
        last_modified: None,
        variants: vec![],
        entries: vec![],
        preview: false,
    };
    let mut recipe = Recipe {
        variants: BTreeMap::new(),
        protocols: BTreeMap::new(),
        entries: BTreeMap::new(),
        thumbnail: string(value, "thumbnail").map(|url| Source {
            url: url.into(),
            name: None,
            headers: headers(value),
        }),
    };
    probe.preview = recipe.thumbnail.is_some();
    if let Some(entries) = value.get("entries").and_then(Value::as_array) {
        probe.content_type = "application/x-dl-collection".into();
        for (index, entry) in entries.iter().take(200).enumerate() {
            let mut url = string(entry, "webpage_url")
                .or_else(|| string(entry, "url"))
                .unwrap_or("")
                .to_owned();
            if string(entry, "ie_key") == Some("Youtube")
                && !url.contains(":")
                && url
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_-".contains(c))
            {
                url = format!("https://www.youtube.com/watch?v={url}");
            }
            if !url.starts_with("http://") && !url.starts_with("https://") {
                continue;
            }
            let id = stable_id(&format!("{index}:{url}"));
            let title = http::safe_name(string(entry, "title").unwrap_or("entry"))?;
            probe.entries.push(Entry {
                id: id.clone(),
                title,
            });
            recipe.entries.insert(
                id,
                Source {
                    url,
                    name: None,
                    headers: original.headers.clone(),
                },
            );
        }
        return Ok((probe, recipe));
    }
    if value.get("is_live") == Some(&Value::Bool(true)) {
        return Err(Fault::new(
            "UNSUPPORTED_TRANSPORT",
            "extract",
            "Live streams require an explicit duration policy; not downloaded implicitly",
        ));
    }
    let formats: Vec<&Value> = value
        .get("formats")
        .and_then(Value::as_array)
        .map(|v| v.iter().collect())
        .unwrap_or_else(|| vec![value]);
    let supported: Vec<&Value> = formats
        .into_iter()
        .filter(|f| f.get("has_drm") != Some(&Value::Bool(true)) && string(f, "url").is_some())
        .collect();
    let mut audio: Vec<&Value> = supported
        .iter()
        .copied()
        .filter(|f| !codec(f, "vcodec") && codec(f, "acodec"))
        .collect();
    audio.sort_by(|a, b| {
        a.get("abr")
            .and_then(Value::as_f64)
            .unwrap_or(0.)
            .total_cmp(&b.get("abr").and_then(Value::as_f64).unwrap_or(0.))
    });
    for (index, format) in supported.iter().enumerate() {
        let mut streams = vec![*format];
        let video = codec(format, "vcodec");
        let audio_only = !video && codec(format, "acodec");
        if video && !codec(format, "acodec") {
            let preferred = audio
                .iter()
                .rev()
                .find(|a| {
                    native(a)
                        && ((extension(format) == "mp4")
                            == matches!(extension(a).as_str(), "m4a" | "mp4"))
                })
                .or_else(|| audio.iter().rev().find(|a| native(a)))
                .or_else(|| audio.last());
            if let Some(audio) = preferred {
                streams.push(*audio);
            } else {
                continue;
            }
        }
        let key = streams
            .iter()
            .map(|s| string(s, "format_id").unwrap_or("direct"))
            .collect::<Vec<_>>()
            .join("+");
        let id = stable_id(&if key == "direct" {
            format!("{index}:{key}")
        } else {
            key.clone()
        });
        let ext = if streams.len() == 2 {
            if extension(format) == "mp4" && matches!(extension(streams[1]).as_str(), "m4a" | "mp4")
            {
                "mp4".to_owned()
            } else {
                "mkv".to_owned()
            }
        } else {
            extension(format)
        };
        let total = streams
            .iter()
            .try_fold(0u64, |sum, s| sum.checked_add(size(s)?));
        let width = format
            .get("width")
            .and_then(Value::as_u64)
            .filter(|v| *v > 0);
        let height = format
            .get("height")
            .and_then(Value::as_u64)
            .filter(|v| *v > 0);
        let label = if audio_only {
            format!("Audio · {ext} · {key}")
        } else {
            let resolution = match (width, height) {
                (Some(w), Some(h)) => format!("{w}×{h}"),
                (_, Some(h)) => format!("{h}p"),
                _ => "Unknown resolution".into(),
            };
            format!("{resolution} · {ext} · {key}")
        };
        let public = Variant {
            id: id.clone(),
            label: label
                .chars()
                .filter(|c| !c.is_control())
                .take(180)
                .collect(),
            extension: ext,
            width,
            height,
            size: total,
            estimated: streams
                .iter()
                .any(|s| s.get("filesize").and_then(Value::as_u64).is_none()),
            audio_only,
            requires_explicit_quality: format
                .get("requires_explicit_quality")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            native_http: streams.iter().all(|s| native(s)),
            transport: if streams.iter().all(|s| native(s)) {
                "http"
            } else if streams
                .iter()
                .all(|s| native(s) || matches!(string(s, "protocol"), Some("m3u8" | "m3u8_native")))
            {
                "hls"
            } else {
                "unsupported"
            }
            .into(),
        };
        let sources: Vec<_> = streams
            .iter()
            .enumerate()
            .filter_map(|(i, s)| source(s, value, format!("track-{i}.{}", extension(s))))
            .collect();
        recipe.protocols.insert(
            id.clone(),
            streams
                .iter()
                .map(|s| string(s, "protocol").unwrap_or("http").to_owned())
                .collect(),
        );
        recipe.variants.insert(id, sources);
        probe.variants.push(public);
    }
    if probe.variants.is_empty() {
        return Err(Fault::new(
            "NO_SUITABLE_VARIANT",
            "extract",
            "No unencrypted downloadable formats were found",
        ));
    }
    Ok((probe, recipe))
}
pub fn select<'a>(probe: &'a Probe, options: &Options) -> Result<&'a Variant, Fault> {
    let selected = if let Some(id) = &options.variant {
        probe.variants.iter().find(|v| &v.id == id).ok_or_else(|| {
            Fault::new(
                "NO_SUITABLE_VARIANT",
                "policy",
                "Selected variant is not present in this probe",
            )
        })?
    } else {
        let audio =
            options.quality == Quality::Audio || probe.variants.iter().all(|v| v.audio_only);
        let ceiling = match options.quality {
            Quality::Balanced => 1080,
            Quality::Small => 480,
            _ => u64::MAX,
        };
        let mut candidates: Vec<_> = probe
            .variants
            .iter()
            .filter(|v| {
                v.audio_only == audio
                    && v.resolution().unwrap_or(0) <= ceiling
                    && v.supported()
                    && (!v.requires_explicit_quality || options.quality == Quality::Original)
            })
            .collect();
        if candidates.is_empty() {
            return Err(Fault::new(
                "NO_SUITABLE_VARIANT",
                "policy",
                "No supported format matches the quality preset; inspect variants or use an external resolver",
            ));
        }
        candidates.sort_by_key(|v| (v.resolution().unwrap_or(0), v.size.unwrap_or(0)));
        candidates
            .iter()
            .rev()
            .find(|v| {
                v.size.is_some_and(|s| s <= options.max_bytes)
                    || v.size.is_none() && options.allow_unknown
            })
            .copied()
            .unwrap_or(candidates[0])
    };
    if !selected.supported() {
        return Err(Fault::new(
            "UNSUPPORTED_TRANSPORT",
            "policy",
            "Selected transport is not implemented; HTTP tracks and finite unencrypted HLS are supported",
        ));
    }
    if selected.size.is_none() && !options.allow_unknown {
        return Err(Fault::new(
            "SIZE_UNKNOWN",
            "policy",
            "Media size is unknown; explicit allow_unknown is required",
        ));
    }
    if selected.size.is_some_and(|s| s > options.max_bytes) {
        return Err(Fault::new(
            "BUDGET_EXCEEDED",
            "policy",
            "Selected media tracks exceed the byte budget",
        ));
    }
    Ok(selected)
}
pub(crate) async fn merge(
    tools: &Tools,
    inputs: &[PathBuf],
    output: &Path,
    extension: &str,
    cancel: &CancellationToken,
) -> Result<(), Fault> {
    let mut args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-nostdin".into(),
        "-n".into(),
    ];
    for input in inputs {
        local_input(&mut args, input);
    }
    args.extend([
        "-map".into(),
        "0:v:0".into(),
        "-map".into(),
        "1:a:0".into(),
        "-c".into(),
        "copy".into(),
    ]);
    let container = if extension == "mp4" {
        "mp4"
    } else {
        "matroska"
    };
    args.extend(["-f".into(), container.into(), output.into()]);
    let result = process::run(
        tools.ffmpeg.as_os_str(),
        &args,
        b"",
        cancel,
        Duration::from_secs(1800),
    )
    .await?;
    if !result.success {
        return Err(
            Fault::new("MERGE_FAILED", "merge", "ffmpeg stream-copy merge failed")
                .cause(process::diagnostic(&result.stderr, &[])),
        );
    }
    Ok(())
}
fn local_input(args: &mut Vec<OsString>, path: &Path) {
    args.extend([
        "-protocol_whitelist".into(),
        "file,pipe".into(),
        "-format_whitelist".into(),
        "mov,matroska,mpegts,aac,mp3,ogg,flac".into(),
        "-i".into(),
        path.into(),
    ]);
}
pub(crate) async fn remux(
    tools: &Tools,
    input: &Path,
    output: &Path,
    extension: &str,
    cancel: &CancellationToken,
) -> Result<(), Fault> {
    let container = match extension {
        "mp4" => "mp4",
        "m4a" => "ipod",
        "webm" => "webm",
        "mp3" => "mp3",
        "opus" => "opus",
        _ => "matroska",
    };
    let mut args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-nostdin".into(),
        "-n".into(),
    ];
    local_input(&mut args, input);
    args.extend([
        "-map".into(),
        "0".into(),
        "-c".into(),
        "copy".into(),
        "-f".into(),
        container.into(),
        output.into(),
    ]);
    let result = process::run(
        tools.ffmpeg.as_os_str(),
        &args,
        b"",
        cancel,
        Duration::from_secs(1800),
    )
    .await?;
    if !result.success {
        return Err(
            Fault::new("MERGE_FAILED", "remux", "ffmpeg stream-copy remux failed")
                .cause(process::diagnostic(&result.stderr, &[])),
        );
    }
    Ok(())
}
pub async fn doctor(tools: &Tools, cancel: &CancellationToken) -> serde_json::Value {
    let mut tools_out = serde_json::Map::new();
    for (name, path, flag) in [
        ("yt-dlp", &tools.yt_dlp, "--version"),
        ("ffmpeg", &tools.ffmpeg, "-version"),
    ] {
        let value = match process::run(
            path.as_os_str(),
            &[flag.into()],
            b"",
            cancel,
            // First launch of a standalone yt-dlp includes unpacking and OS checks.
            Duration::from_secs(30),
        )
        .await
        {
            Ok(result) if result.success => {
                serde_json::json!({"available":true,"version":process::diagnostic(result.stdout.split(|b|*b==b'\n').next().unwrap_or_default(),&[])})
            }
            Ok(_) => serde_json::json!({"available":false,"reason":"nonzero exit"}),
            Err(fault) => serde_json::json!({"available":false,"reason":fault.code}),
        };
        tools_out.insert(name.into(), value);
    }
    serde_json::json!({"os":std::env::consts::OS,"arch":std::env::consts::ARCH,"tools":tools_out,"native_http_requires_external_tools":false,"auto_install":false})
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn fixture() -> Value {
        json!({"title":"Demo","thumbnail":"https://x/secret.jpg","formats":[{"format_id":"a","url":"https://x/a","protocol":"https","ext":"m4a","acodec":"aac","vcodec":"none","filesize":100},{"format_id":"v","url":"https://x/v","protocol":"https","ext":"mp4","acodec":"none","vcodec":"avc","height":1080,"filesize":200},{"format_id":"4k","url":"https://x/4k","protocol":"https","ext":"mp4","acodec":"aac","vcodec":"avc","height":2160,"filesize":900}]})
    }
    #[tokio::test]
    async fn extractor_does_not_forward_unscoped_caller_credentials() {
        let tools = Tools {
            yt_dlp: "deliberately-missing-extractor".into(),
            ffmpeg: "unused".into(),
        };
        let home = tempfile::tempdir().unwrap();
        let engine = crate::Engine::open_with_tools(home.path(), tools).unwrap();
        for name in ["Authorization", "COOKIE", "X-Api-Key", "Referer"] {
            let mut source = Source::url("https://example.test/page".into());
            source.headers.insert(name.into(), "private-value".into());
            let error = inspect(&engine, &source, &CancellationToken::new())
                .await
                .err()
                .unwrap();
            assert_eq!(error.code, "EXTRACTOR_HEADER_SCOPE");
            assert!(
                !serde_json::to_string(&error)
                    .unwrap()
                    .contains("private-value")
            );
        }
    }
    #[test]
    fn quality_pairs_and_redaction() {
        let (p, r) = parse(&fixture(), &Source::url("https://x/page".into())).unwrap();
        let v = select(&p, &Options::default()).unwrap();
        assert_eq!(v.height, Some(1080));
        assert_eq!(v.size, Some(300));
        assert_eq!(r.variants[&v.id].len(), 2);
        assert!(!serde_json::to_string(&p).unwrap().contains("https://"));
        let o = Options {
            quality: Quality::Original,
            ..Options::default()
        };
        assert_eq!(select(&p, &o).unwrap().height, Some(2160));
    }
    #[test]
    fn budget_and_exact_selection() {
        let (p, _) = parse(&fixture(), &Source::url("https://x".into())).unwrap();
        let o = Options {
            max_bytes: 10,
            ..Options::default()
        };
        assert_eq!(select(&p, &o).unwrap_err().code, "BUDGET_EXCEEDED");
        let o = Options {
            variant: Some("missing".into()),
            ..Options::default()
        };
        assert_eq!(select(&p, &o).unwrap_err().code, "NO_SUITABLE_VARIANT");
    }
}
