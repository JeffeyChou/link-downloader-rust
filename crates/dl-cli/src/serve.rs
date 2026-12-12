//! `dl serve`: loopback-only, token-protected bridge for the Gopeed extension.
//! Gopeed transfers the handed-off requests itself; dl resolves links and
//! merges separate video/audio tracks afterwards. See docs/gopeed.md.
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use dl_core::{
    Engine,
    handoff::Handoff,
    model::{Fault, Options, Quality},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

pub const DEFAULT_PORT: u16 = 9631;

pub(crate) struct Bridge {
    pub(crate) consents:
        tokio::sync::Mutex<std::collections::HashMap<String, (bool, std::time::Instant)>>,
    pub(crate) prepared: crate::bridge_video::Prepared,
    pub(crate) scans: crate::bridge_cloud::Scans,
    pub(crate) windows: crate::bridge_login::Windows,
    pub(crate) logins: crate::bridge_login::Sessions,
    pub(crate) engine: Engine,
    token: String,
    pub(crate) port: u16,
    /// Serializes merge bookkeeping so two finished parts cannot both merge.
    merge: tokio::sync::Mutex<()>,
    pub(crate) cancel: CancellationToken,
}

/// Read or create the private bearer token in DL_HOME.
pub fn token(home: &Path) -> Result<String, Fault> {
    let path = home.join("serve-token");
    if !path.exists() {
        std::fs::create_dir_all(home).map_err(|e| Fault::io("serve", e))?;
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let mut tmp = tempfile::NamedTempFile::new_in(home).map_err(|e| Fault::io("serve", e))?;
        use std::io::Write;
        tmp.write_all(token.as_bytes())
            .map_err(|e| Fault::io("serve", e))?;
        if let Err(e) = tmp.persist_noclobber(&path)
            && e.error.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(Fault::io("serve", e.error));
        }
    }
    let existing = std::fs::read_to_string(path).map_err(|e| Fault::io("serve", e))?;
    let existing = existing.trim();
    if existing.len() < 32 || !existing.bytes().all(|c| c.is_ascii_graphic()) {
        return Err(Fault::new(
            "STATE_ERROR",
            "serve",
            "Invalid private pairing token",
        ));
    }
    Ok(existing.into())
}

pub async fn run(home: PathBuf, port: u16, cancel: CancellationToken) -> Result<Value, Fault> {
    let engine = Engine::open(&home)?;
    let token = token(&home)?;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let listener = tokio::net::TcpListener::bind(address)
        .await
        .map_err(|e| Fault::io("serve", e))?;
    let port = listener
        .local_addr()
        .map_err(|e| Fault::io("serve", e))?
        .port();
    let bridge = Arc::new(Bridge {
        consents: Default::default(),
        prepared: Default::default(),
        scans: Default::default(),
        windows: Default::default(),
        logins: Default::default(),
        engine,
        token: token.clone(),
        port,
        merge: tokio::sync::Mutex::new(()),
        cancel: cancel.clone(),
    });
    let app = Router::new()
        .route("/v1/health", get(health))
        .route("/v1/gopeed/stop", post(stop))
        .route("/v1/gopeed/playlist/{name}", get(playlist))
        .route("/v1/gopeed/transfers", get(transfers))
        .route(
            "/v1/gopeed/prepare-video",
            post(crate::bridge_video::prepare),
        )
        .route("/v1/gopeed/resolve", post(resolve))
        .route("/v1/gopeed/video/{id}", get(crate::bridge_video::video))
        .route("/v1/gopeed/done", post(done))
        .route("/v1/gopeed/feedback", post(feedback))
        .route("/v1/gopeed/refresh-track", post(refresh_track))
        .route("/v1/gopeed/file-status", post(crate::bridge_cloud::status))
        .route("/v1/gopeed/release", post(crate::bridge_cloud::release))
        .route("/v1/gopeed/start", post(crate::bridge_cloud::start))
        .route("/v1/gopeed/file/{id}", get(crate::bridge_cloud::data))
        .route(
            "/v1/gopeed/login-window",
            get(crate::bridge_login::window_page).post(crate::bridge_login::window_action),
        )
        .route("/v1/gopeed/login", post(crate::bridge_login::login))
        .layer(middleware::from_fn_with_state(bridge.clone(), guard))
        .with_state(bridge);
    eprintln!("dl serve listening on http://127.0.0.1:{port} (loopback only)");
    eprintln!("Gopeed extension settings → endpoint: http://127.0.0.1:{port}");
    if std::io::IsTerminal::is_terminal(&std::io::stderr()) {
        eprintln!("                            token:    {token}");
    }
    eprintln!("Press Ctrl-C to stop.");
    axum::serve(listener, app)
        .with_graceful_shutdown(async move { cancel.cancelled().await })
        .await
        .map_err(|e| Fault::io("serve", e))?;
    Ok(json!({"status":"stopped","port":port}))
}

/// Reject non-loopback Host headers (DNS rebinding) and missing/wrong tokens.
async fn guard(State(bridge): State<Arc<Bridge>>, request: Request, next: Next) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    let allowed = [
        format!("127.0.0.1:{}", bridge.port),
        format!("localhost:{}", bridge.port),
    ];
    if !allowed.iter().any(|a| a == host) {
        return failure(StatusCode::FORBIDDEN, "FORBIDDEN", "Loopback host required");
    }
    let valid = if let Some(id) = request.uri().path().strip_prefix("/v1/gopeed/file/") {
        request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.strip_prefix("Bearer "))
            .is_some_and(|v| bridge.engine.gopeed_can_read(id, v))
    } else {
        request.uri().path().starts_with("/v1/gopeed/video/")
            || request.uri().path() == "/v1/gopeed/login-window"
            || request.uri().path().starts_with("/v1/gopeed/playlist/")
            || request.uri().path() == "/v1/health"
            || authorized(request.headers(), &bridge.token)
    };
    if !valid {
        return failure(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "Missing or wrong dl serve token",
        );
    }
    next.run(request).await
}
fn authorized(headers: &HeaderMap, token: &str) -> bool {
    let Some(given) = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
    else {
        return false;
    };
    // Constant-time comparison of equal-length ASCII tokens.
    given.len() == token.len()
        && given
            .bytes()
            .zip(token.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}
pub(crate) fn failure(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({"error":{"code":code,"message":message}})),
    )
        .into_response()
}
pub(crate) fn fault_response(fault: Fault) -> Response {
    let status = if fault.blocked() {
        StatusCode::CONFLICT
    } else if matches!(fault.code.as_str(), "NOT_FOUND") {
        StatusCode::NOT_FOUND
    } else if matches!(
        fault.code.as_str(),
        "INVALID_URL" | "INVALID_ARGUMENT" | "URL_UNSUPPORTED" | "UNSAFE_PATH"
    ) {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::BAD_GATEWAY
    };
    (status, Json(json!({"error":fault}))).into_response()
}

pub(crate) fn provider_error(fault: Fault, site: Option<&str>) -> Response {
    if let Some(site) = site
        && (fault.code == "AUTH_REQUIRED"
            || (fault.code == "SITE_CHALLENGE"
                && matches!(site, "instagram" | "douyin" | "xiaohongshu")))
    {
        return (
            StatusCode::CONFLICT,
            Json(json!({"error":fault,"login_site":site})),
        )
            .into_response();
    }
    fault_response(fault)
}

async fn playlist(
    State(b): State<Arc<Bridge>>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Response {
    match b
        .engine
        .gopeed_playlist(name.strip_suffix(".m3u8").unwrap_or(""))
    {
        Ok(url) => (
            StatusCode::TEMPORARY_REDIRECT,
            [
                (header::LOCATION, url),
                (header::CACHE_CONTROL, "private, no-store".into()),
            ],
        )
            .into_response(),
        Err(e) => fault_response(e),
    }
}
async fn stop(State(b): State<Arc<Bridge>>) -> Json<Value> {
    b.cancel.cancel();
    Json(json!({"stopped":true}))
}
pub(crate) fn pairing_id(token: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(token.as_bytes()))
}
async fn transfers(State(b): State<Arc<Bridge>>) -> Json<Value> {
    Json(json!({"cloud":b.engine.active_cloud_transfers()}))
}
async fn health(State(b): State<Arc<Bridge>>) -> Json<Value> {
    Json(
        json!({"ok":true,"service":"dl","bridge_protocol":2,"bridge_version":crate::installer::version(),"pairing":pairing_id(&b.token),"version":env!("CARGO_PKG_VERSION")}),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResolveRequest {
    #[serde(default)]
    danmaku: bool,
    #[serde(default)]
    discover: bool,
    clip: Option<String>,
    account: Option<String>,
    url: String,
    #[serde(default)]
    quality: Option<Quality>,
    #[serde(default)]
    max_bytes: Option<u64>,
    #[serde(default)]
    allow_unknown: bool,
    #[serde(default)]
    keep_tracks: bool,
    #[serde(default)]
    prompt_password: bool,
}

/// Gopeed `Resource` JSON for an onResolve handler.
pub fn resource(handoff: &Handoff, port: u16) -> Value {
    let files: Vec<Value> = handoff
        .files
        .iter()
        .map(|file| {
            let mut labels = serde_json::Map::new();
            if let Some(id)=&file.refresh{labels.insert("dl_track".into(),json!(id));}
            if let Some(id) = &handoff.merge {
                labels.insert("dl_merge".into(), json!(id));
            }
            json!({
                "name": file.name,
                "path": "",
                "size": file.size.unwrap_or(0),
                "req": {"url": file.playlist.as_ref().map(|id|format!("http://127.0.0.1:{port}/v1/gopeed/playlist/{id}.m3u8")).as_deref().unwrap_or(&file.url), "extra": {"header": file.headers}, "labels": labels}
            })
        })
        .collect();
    let size: u64 = handoff.files.iter().filter_map(|f| f.size).sum();
    json!({"name": handoff.name, "size": size, "range": true, "files": files})
}

async fn resolve(
    State(bridge): State<Arc<Bridge>>,
    Json(request): Json<ResolveRequest>,
) -> Response {
    let mut options = Options::default();
    if let Some(quality) = request.quality {
        options.quality = quality;
    }
    options.max_bytes = request.max_bytes.unwrap_or(u64::MAX);
    options.allow_unknown = request.allow_unknown;
    if let Some(provider) = dl_core::pan::gopeed::provider(&request.url) {
        return match crate::bridge_cloud::browse(
            bridge,
            request.url,
            provider,
            request.prompt_password,
            request.account,
        )
        .await
        {
            Ok(resource) => Json(resource).into_response(),
            Err(e) => provider_error(e, Some(provider)),
        };
    }
    let login_site = dl_core::sites::login_site(&request.url);
    let clip = match request
        .clip
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(dl_core::video::Clip::parse)
        .transpose()
    {
        Ok(clip) => clip,
        Err(e) => return fault_response(e),
    };
    match crate::bridge_video::resolve(
        &bridge,
        request.url,
        options,
        request.keep_tracks,
        request.danmaku,
        clip,
        request.discover,
    )
    .await
    {
        Ok(v) => Json(v).into_response(),
        Err(e) => provider_error(e, login_site),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DoneRequest {
    merge: String,
    path: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrackRequest {
    id: String,
    retained: bool,
}
async fn refresh_track(State(b): State<Arc<Bridge>>, Json(req): Json<TrackRequest>) -> Response {
    match b.engine.renew_track(&req.id, req.retained, &b.cancel).await {
        Ok(file) => Json(json!(file)).into_response(),
        Err(e) => fault_response(e),
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Feedback {
    failed: bool,
    #[serde(default)]
    notify: bool,
}
async fn feedback(State(b): State<Arc<Bridge>>, Json(f): Json<Feedback>) -> Response {
    let state = if f.failed { "failed" } else { "completed" };
    if let Err(e) = b.engine.record_bridge_result("download", state, None) {
        return fault_response(e);
    }
    if f.notify && f.failed {
        notify("下载失败，请在 Gopeed 查看任务详情。").await
    }
    Json(json!({"state":state})).into_response()
}
async fn notify(message: &str) {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = tokio::process::Command::new("osascript");
        c.args([
            "-e",
            "on run argv",
            "-e",
            "display notification (item 1 of argv) with title \"Gopeed · dl\"",
            "-e",
            "end run",
            "--",
            message,
        ]);
        c
    };
    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut c = tokio::process::Command::new("notify-send");
        c.args(["Gopeed · dl", message]);
        c
    };
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        cmd.kill_on_drop(true);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), cmd.output()).await;
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    eprintln!("{message}");
}
async fn done(State(bridge): State<Arc<Bridge>>, Json(request): Json<DoneRequest>) -> Response {
    let worker = bridge.clone();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let serial = worker.merge.lock().await;
        let result = worker
            .engine
            .handoff_part_done(&request.merge, &request.path, worker.cancel.child_token())
            .await;
        drop(serial);
        use dl_core::handoff::MergeStatus;
        let message = match &result {
            Ok(MergeStatus::Merged { .. }) => {
                let _ = worker
                    .engine
                    .record_bridge_result("merge", "completed", None);
                Some("音视频已合并，成品已保存到下载目录。")
            }
            Ok(MergeStatus::Waiting { .. }) => None,
            Err(e) => {
                let _ = worker
                    .engine
                    .record_bridge_result("merge", "failed", Some(&e.code));
                Some("合并失败，原轨道已保留。可用 dl gopeed status 查看原因。")
            }
        };
        let _ = tx.send(result);
        if let Some(message) = message {
            notify(message).await
        }
    });
    match tokio::time::timeout(std::time::Duration::from_secs(15), rx).await {
        Ok(Ok(Ok(status))) => Json(json!(status)).into_response(),
        Ok(Ok(Err(e))) => fault_response(e),
        Ok(Err(_)) => failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "MERGE_FAILED",
            "Merge worker interrupted",
        ),
        Err(_) => (StatusCode::ACCEPTED, Json(json!({"status":"merging"}))).into_response(),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tokens_compare_exactly() {
        let mut headers = HeaderMap::new();
        assert!(!authorized(&headers, "abc"));
        headers.insert(header::AUTHORIZATION, "Bearer abd".parse().unwrap());
        assert!(!authorized(&headers, "abc"));
        headers.insert(header::AUTHORIZATION, "Bearer abc".parse().unwrap());
        assert!(authorized(&headers, "abc"));
        headers.insert(header::AUTHORIZATION, "Bearer abcd".parse().unwrap());
        assert!(!authorized(&headers, "abc"));
    }
    #[test]
    fn resource_labels_merge_parts() {
        let handoff = Handoff {
            name: "t".into(),
            files: vec![dl_core::handoff::HandoffFile {
                name: "t.track0.mp4".into(),
                size: Some(3),
                url: "https://cdn.example/v".into(),
                playlist: None,
                refresh: None,
                headers: Default::default(),
            }],
            merge: Some("m".into()),
            notes: vec![],
        };
        let value = resource(&handoff, 9631);
        assert_eq!(value["files"][0]["req"]["labels"]["dl_merge"], "m");
        assert_eq!(value["size"], 3);
    }
}
