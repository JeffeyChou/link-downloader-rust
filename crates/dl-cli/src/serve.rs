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
    model::{Fault, Options, Quality, Source},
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

struct Bridge {
    engine: Engine,
    token: String,
    port: u16,
    /// Serializes merge bookkeeping so two finished parts cannot both merge.
    merge: tokio::sync::Mutex<()>,
    cancel: CancellationToken,
}

/// Read or create the private bearer token in DL_HOME.
pub fn token(home: &Path) -> Result<String, Fault> {
    let path = home.join("serve-token");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let existing = existing.trim().to_string();
        if existing.len() >= 32 {
            return Ok(existing);
        }
    }
    std::fs::create_dir_all(home).map_err(|e| Fault::io("serve", e))?;
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    use std::io::Write;
    options
        .open(&path)
        .and_then(|mut file| file.write_all(token.as_bytes()))
        .map_err(|e| Fault::io("serve", e))?;
    Ok(token)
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
        engine,
        token: token.clone(),
        port,
        merge: tokio::sync::Mutex::new(()),
        cancel: cancel.clone(),
    });
    let app = Router::new()
        .route("/v1/health", get(health))
        .route("/v1/gopeed/resolve", post(resolve))
        .route("/v1/gopeed/done", post(done))
        .layer(middleware::from_fn_with_state(bridge.clone(), guard))
        .with_state(bridge);
    eprintln!("dl serve listening on http://127.0.0.1:{port} (loopback only)");
    eprintln!("Gopeed extension settings → endpoint: http://127.0.0.1:{port}");
    eprintln!("                            token:    {token}");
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
    if request.uri().path() != "/v1/health" && !authorized(request.headers(), &bridge.token) {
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
fn failure(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(json!({"error":{"code":code,"message":message}})),
    )
        .into_response()
}
fn fault_response(fault: Fault) -> Response {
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

async fn health() -> Json<Value> {
    Json(json!({"ok":true,"service":"dl","version":env!("CARGO_PKG_VERSION")}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResolveRequest {
    url: String,
    #[serde(default)]
    quality: Option<Quality>,
    #[serde(default)]
    max_bytes: Option<u64>,
    #[serde(default)]
    allow_unknown: bool,
    #[serde(default)]
    keep_tracks: bool,
}

/// Gopeed `Resource` JSON for an onResolve handler.
pub fn resource(handoff: &Handoff) -> Value {
    let files: Vec<Value> = handoff
        .files
        .iter()
        .map(|file| {
            let mut labels = serde_json::Map::new();
            if let Some(id) = &handoff.merge {
                labels.insert("dl_merge".into(), json!(id));
            }
            json!({
                "name": file.name,
                "path": "",
                "size": file.size.unwrap_or(0),
                "req": {"url": file.url, "extra": {"header": file.headers}, "labels": labels}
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
    if let Some(max) = request.max_bytes {
        options.max_bytes = max;
    }
    options.allow_unknown = request.allow_unknown;
    let result = bridge
        .engine
        .handoff(
            Source::url(request.url),
            options,
            !request.keep_tracks,
            bridge.cancel.child_token(),
        )
        .await;
    match result {
        Ok(handoff) => {
            eprintln!(
                "resolved: {} ({} file(s){})",
                handoff.name,
                handoff.files.len(),
                if handoff.merge.is_some() {
                    ", merge after download"
                } else {
                    ""
                }
            );
            Json(json!({"resource": resource(&handoff), "notes": handoff.notes})).into_response()
        }
        Err(fault) => {
            eprintln!("resolve failed: {} ({})", fault.message, fault.code);
            fault_response(fault)
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DoneRequest {
    merge: String,
    path: PathBuf,
}

async fn done(State(bridge): State<Arc<Bridge>>, Json(request): Json<DoneRequest>) -> Response {
    // Respond at once; Gopeed calls onDone while finishing its task, so the
    // stream-copy merge runs in the background and is reported here.
    let worker = bridge.clone();
    tokio::spawn(async move {
        let _serial = worker.merge.lock().await;
        match worker
            .engine
            .handoff_part_done(&request.merge, &request.path, worker.cancel.child_token())
            .await
        {
            Ok(status) => eprintln!("merge {}: {}", request.merge, json!(status)),
            Err(fault) => eprintln!(
                "merge {} failed: {} ({})",
                request.merge, fault.message, fault.code
            ),
        }
    });
    (StatusCode::ACCEPTED, Json(json!({"status":"accepted"}))).into_response()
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
                headers: Default::default(),
            }],
            merge: Some("m".into()),
            notes: vec![],
        };
        let value = resource(&handoff);
        assert_eq!(value["files"][0]["req"]["labels"]["dl_merge"], "m");
        assert_eq!(value["size"], 3);
    }
}
