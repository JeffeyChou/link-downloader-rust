//! A selected playlist item or clip becomes one Gopeed file. FFmpeg receives
//! only short-lived loopback input URLs, with no site headers on its argv.
use crate::serve::{Bridge, failure, fault_response};
use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use dl_core::{
    Engine,
    model::{Fault, Options, Source},
    video::{Clip, Inputs, VideoChoice},
};
use serde_json::{Value, json};
use std::{process::Stdio, sync::Arc};
use tokio::{io::AsyncReadExt, process::Command};

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
pub(crate) type Prepared = tokio::sync::Mutex<HashMap<String, (Instant, Inputs)>>;
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selection {
    id: String,
    key: String,
}
/// The extension can present a sign-in choice during onStart. Resolve only
/// selected items and consume prepared data once on the local GET.
pub(crate) async fn prepare(State(b): State<Arc<Bridge>>, Json(s): Json<Selection>) -> Response {
    let site = match b.engine.video_login_site(&s.id, &s.key) {
        Ok(v) => v,
        Err(e) => return fault_response(e),
    };
    if b.engine.video_kind(&s.id, &s.key).unwrap_or(false) {
        return Json(json!({"ready":true})).into_response();
    }
    match b.engine.video_inputs(&s.id, &s.key, &b.cancel).await {
        Ok(inputs) => {
            let mut cache = b.prepared.lock().await;
            cache.retain(|_, (time, _)| time.elapsed() < Duration::from_secs(90));
            if cache.len() < 128 {
                cache.insert(s.id, (Instant::now(), inputs));
            }
            Json(json!({"ready":true})).into_response()
        }
        Err(e) => crate::serve::provider_error(e, site),
    }
}
pub(crate) async fn resolve(
    b: &Bridge,
    raw: String,
    opts: Options,
    keep: bool,
    comments: bool,
    clip: Option<Clip>,
    discover: bool,
) -> Result<Value, Fault> {
    let page = Source::url(raw);
    let probe = if discover {
        b.engine
            .discover_media(&page, b.cancel.child_token())
            .await?
    } else {
        b.engine.probe(page, b.cancel.child_token()).await?
    };
    let mut choices = Vec::new();
    if !probe.entries.is_empty() || clip.is_some() || comments {
        choices = b
            .engine
            .video_choices(&probe, opts.quality, clip, comments)?;
    }
    let mut resource = if choices.is_empty() || (probe.entries.is_empty() && clip.is_none()) {
        let handoff = b
            .engine
            .handoff_probe(probe, opts, !keep, b.cancel.child_token())
            .await?;
        json!({"resource":crate::serve::resource(&handoff,b.port),"notes":handoff.notes})
    } else {
        json!({"resource":{"name":probe.name,"size":0,"range":false,"files":[]}})
    };
    if let Some(files) = resource["resource"]["files"].as_array_mut() {
        for VideoChoice { id, key, name } in choices {
            let url = format!("http://127.0.0.1:{}/v1/gopeed/video/{id}", b.port);
            files.push(json!({"name":name,"path":"","size":0,"req":{
                "url":url,"rawUrl":format!("{url}?selected"),"proxy":{"mode":"none"},
                "labels":{"dl_video":id},"extra":{"header":{"Authorization":format!("Bearer {key}")}}
            }}))
        }
    }
    Ok(resource)
}

pub(crate) async fn video(
    State(b): State<Arc<Bridge>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(key) = headers
        .get(header::AUTHORIZATION)
        .and_then(|s| s.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
    else {
        return failure(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "Video read credential required",
        );
    };
    let ass = match b.engine.video_kind(&id, key) {
        Ok(v) => v,
        Err(e) => return fault_response(e),
    };
    if ass {
        return match b.engine.video_ass(&id, key, &b.cancel).await {
            Ok(ass) => (
                [
                    ("content-type", "text/x-ssa; charset=utf-8"),
                    ("cache-control", "private, no-store"),
                ],
                ass,
            )
                .into_response(),
            Err(e) => fault_response(e),
        };
    }
    let prepared = b.prepared.lock().await.remove(&id);
    let input = match prepared {
        Some((at, inputs)) if at.elapsed() < Duration::from_secs(90) => inputs,
        _ => match b.engine.video_inputs(&id, key, &b.cancel).await {
            Ok(v) => v,
            Err(e) => return fault_response(e),
        },
    };
    match mux(b.engine.clone(), input, b.cancel.child_token()).await {
        Ok(body) => (
            [
                ("content-type", "video/mp4"),
                ("cache-control", "private, no-store"),
            ],
            body,
        )
            .into_response(),
        Err(e) => fault_response(e),
    }
}

struct Relay {
    engine: Engine,
    inputs: Vec<Source>,
    sizes: Vec<Option<u64>>,
    secret: String,
}
async fn relay(
    State(state): State<Arc<Relay>>,
    Path((key, index)): Path<(String, usize)>,
    headers: HeaderMap,
) -> Response {
    let Some(input) = state.inputs.get(index).filter(|_| key == state.secret) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let range = headers
        .get(header::RANGE)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("bytes=0-");
    let response = match state
        .engine
        .media_range(input, range, state.sizes[index])
        .await
    {
        Ok(r) => r,
        Err(e) => return fault_response(e),
    };
    let mut out = Response::builder().status(response.status());
    for h in [
        header::CONTENT_LENGTH,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
        header::CONTENT_TYPE,
    ] {
        if let Some(v) = response.headers().get(&h) {
            out = out.header(h, v)
        }
    }
    out.body(Body::from_stream(response.bytes_stream()))
        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}
struct Stream {
    child: tokio::process::Child,
    stdout: tokio::process::ChildStdout,
    server: tokio::task::JoinHandle<()>,
    cancel: tokio_util::sync::CancellationToken,
    emitted: bool,
}
impl Drop for Stream {
    fn drop(&mut self) {
        self.server.abort();
        let _ = self.child.start_kill();
    }
}
async fn mux(
    engine: Engine,
    inputs: Inputs,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<Body, Fault> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| Fault::io("video", e))?;
    let addr = listener.local_addr().map_err(|e| Fault::io("video", e))?;
    let secret = uuid::Uuid::new_v4().simple().to_string();
    let count = inputs.tracks.len();
    let router = Router::new()
        .route("/{key}/{index}", get(relay))
        .with_state(Arc::new(Relay {
            engine,
            secret: secret.clone(),
            inputs: inputs.tracks,
            sizes: inputs.sizes,
        }));
    let mut cmd = Command::new(inputs.ffmpeg);
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env_remove("http_proxy")
        .env_remove("HTTP_PROXY")
        .args(["-nostdin", "-v", "error", "-xerror"]);
    for i in 0..count {
        if let Some(c) = inputs.clip {
            cmd.arg("-ss").arg(c.start.to_string());
        }
        cmd.args([
            "-protocol_whitelist",
            "http,tcp",
            "-format_whitelist",
            "mov,matroska,mpegts,aac,mp3,ogg,flac",
            "-i",
        ])
        .arg(format!("http://{addr}/{secret}/{i}"));
    }
    if let Some(c) = inputs.clip {
        cmd.arg("-t").arg((c.end - c.start).to_string());
    }
    if inputs.audio {
        cmd.args(["-map", "0:a:0"]);
    } else if count == 2 {
        cmd.args(["-map", "0:v:0", "-map", "1:a:0"]);
    } else {
        cmd.args(["-map", "0:v:0", "-map", "0:a:0?"]);
    }
    if inputs.clip.is_some() {
        // Decode from the preceding keyframe and discard pre-roll. Packet
        // copy alone can prepend several seconds of unwanted video.
        if !inputs.audio {
            cmd.args([
                "-c:v", "libx264", "-preset", "veryfast", "-crf", "18", "-bf", "0",
            ]);
        }
        cmd.args(["-c:a", "aac"]);
    } else {
        cmd.args(["-c", "copy", "-avoid_negative_ts", "make_zero"]);
    }
    cmd.args([
        "-movflags",
        "frag_keyframe+empty_moov+default_base_moof",
        "-frag_duration",
        "2000000",
        "-f",
        "mp4",
        "pipe:1",
    ]);
    let mut child = cmd.spawn().map_err(|_| {
        Fault::new(
            "DEPENDENCY_MISSING",
            "video",
            "Install ffmpeg to download selected playlist entries or clips",
        )
    })?;
    let stdout = child.stdout.take().expect("piped stdout");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let stream = Stream {
        child,
        stdout,
        server,
        cancel,
        emitted: false,
    };
    Ok(Body::from_stream(futures_util::stream::try_unfold(
        stream,
        |mut s| async move {
            let mut buf = vec![0; 64 << 10];
            let n = tokio::select! {_=s.cancel.cancelled()=>return Err(std::io::Error::other("cancelled")),n=s.stdout.read(&mut buf)=>n?};
            if n == 0 {
                if !s.child.wait().await?.success() || !s.emitted {
                    return Err(std::io::Error::other("media processing failed"));
                }
                return Ok(None);
            }
            s.emitted = true;
            buf.truncate(n);
            Ok(Some((Bytes::from(buf), s)))
        },
    )))
}
