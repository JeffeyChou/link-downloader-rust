use super::serve::{Bridge, failure, fault_response};
use axum::{
    Json,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use dl_core::{model::Fault, pan::gopeed::Choice};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
// Gopeed bounds each extension event. Keep only the user-requested metadata
// scan alive across that deadline so retrying a large share can use its result.
type ScanResult = Option<Arc<Result<Value, Fault>>>;
pub type Scans = tokio::sync::Mutex<
    std::collections::HashMap<
        String,
        (std::time::Instant, tokio::sync::watch::Receiver<ScanResult>),
    >,
>;
pub async fn browse(
    b: Arc<Bridge>,
    url: String,
    provider: &'static str,
    prompt: bool,
    alias: Option<String>,
) -> Result<Value, Fault> {
    use sha2::{Digest, Sha256};
    use std::time::{Duration, Instant};
    let engine = if provider == "quark" {
        b.engine.scoped_account(provider, alias.as_deref())?
    } else {
        b.engine.clone()
    };
    let account = if provider == "quark" {
        engine.quark_login_name()?
    } else {
        String::new()
    };
    let key = format!("{:x}-{prompt}-{account}", Sha256::digest(url.as_bytes()));
    let mut scans = b.scans.lock().await;
    scans.retain(|_, (t, _)| t.elapsed() < Duration::from_secs(300));
    let mut rx = if let Some((_, rx)) = scans.get(&key) {
        rx.clone()
    } else {
        if scans.len() >= 16 {
            return Err(Fault::new(
                "BUSY",
                "bridge",
                "Too many share previews are pending",
            ));
        }
        let (tx, rx) = tokio::sync::watch::channel(None);
        scans.insert(key.clone(), (Instant::now(), rx.clone()));
        let worker = b.clone();
        tokio::spawn(async move {
            let listing = async {
                let mut result = engine
                    .gopeed_share(url.clone(), String::new(), worker.cancel.child_token())
                    .await;
                if prompt
                    && result
                        .as_ref()
                        .is_err_and(|e| e.code == "PASSWORD_REQUIRED")
                    && let Some(p) = passcode().await
                {
                    result = engine
                        .gopeed_share(url, p, worker.cancel.child_token())
                        .await;
                }
                let files = result?;
                let mut view = resource(worker.port, provider, files)?;
                if provider != "mega" {
                    let info = engine.site_session_status(provider)?;
                    let count = info["unexpired_cookies"].as_u64().unwrap_or_default();
                    let label = match provider {
                        "quark" => "夸克网盘",
                        "baidu" => "百度网盘",
                        _ => "123 云盘",
                    };
                    let account = info["account"].as_str().unwrap_or("");
                    let mut tier = "登录待验证";
                    let mut auth = "not_checked";
                    if count > 0 || info["stored_token"] == true {
                        match tokio::time::timeout(
                            Duration::from_secs(5),
                            engine.check_account(provider, &worker.cancel),
                        )
                        .await
                        {
                            Ok(Ok(v)) => {
                                auth = "verified";
                                tier = match v["member_type"].as_str() {
                                    Some("EXP_SVIP") => "体验超级会员",
                                    Some("SUPER_VIP" | "SVIP") => "超级会员",
                                    Some("VIP") => "会员",
                                    Some("EXP_VIP") => "体验会员",
                                    Some("Z_VIP") => "Z 会员",
                                    Some("NORMAL") => "普通用户",
                                    _ => "已登录",
                                }
                            }
                            Ok(Err(e)) if e.code == "AUTH_REQUIRED" => {
                                tier = "需要重新登录";
                                auth = "expired";
                            }
                            _ => {}
                        }
                    } else {
                        tier = "未登录";
                        auth = "missing"
                    }
                    view["resource"]["name"] = json!(format!("{label} {account} · {tier}"));
                    view["account"] = json!({"authentication":auth,"membership":tier});
                }
                Ok(view)
            };
            let result = tokio::time::timeout(Duration::from_secs(210), listing)
                .await
                .unwrap_or_else(|_| {
                    Err(Fault::new(
                        "PAN_LIST_LIMIT",
                        "bridge",
                        "Share tree exceeded the directory preview time limit",
                    ))
                });
            tx.send_replace(Some(Arc::new(result)));
        });
        rx
    };
    drop(scans);
    let wait = async {
        loop {
            if let Some(v) = rx.borrow_and_update().as_ref() {
                return v.as_ref().clone();
            }
            rx.changed()
                .await
                .map_err(|_| Fault::new("STATE_ERROR", "bridge", "Directory preview stopped"))?;
        }
    };
    match tokio::time::timeout(Duration::from_secs(43), wait).await {
        Ok(result) => {
            let mut scans = b.scans.lock().await;
            if scans
                .get(&key)
                .is_some_and(|(_, current)| current.same_channel(&rx))
            {
                scans.remove(&key);
            }
            result
        }
        Err(_) => Err(Fault::new(
            "LISTING_IN_PROGRESS",
            "bridge",
            "分享目录仍在读取，稍后重新解析同一个链接即可使用本次结果。",
        )),
    }
}
pub fn resource(port: u16, provider: &str, files: Vec<Choice>) -> Result<Value, Fault> {
    let size = files
        .iter()
        .try_fold(0i64, |s, f| s.checked_add(i64::try_from(f.size).ok()?))
        .ok_or_else(|| {
            Fault::new(
                "BUDGET_EXCEEDED",
                "bridge",
                "Share size exceeds Gopeed's supported range",
            )
        })?;
    let files: Vec<_> = files
        .into_iter()
        .map(|f| {
            json!({"name":f.name,"path":f.path,"size":f.size,"req":{
                "url":format!("http://127.0.0.1:{port}/v1/gopeed/file/{}",f.ticket),
            "rawUrl":format!("http://127.0.0.1:{port}/v1/gopeed/file/{}?retry",f.ticket),
                "labels":{"dl_file":f.ticket},"proxy":{"mode":"none"},
                "extra":{"header":{"Authorization":format!("Bearer {}",f.read_key)}}
            }})
        })
        .collect();
    Ok(
        json!({"resource":{"name":format!("{provider} share"),"range":true,"size":size,"files":files}}),
    )
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    #[serde(default)]
    connections: u8,
    account: Option<String>,
    ticket: String,
    #[serde(default)]
    allow_save: bool,
    #[serde(default)]
    prompt_save: bool,
    max_bytes: Option<u64>,
}
pub async fn start(State(b): State<Arc<Bridge>>, Json(r): Json<Start>) -> Response {
    let provider = match b.engine.gopeed_provider(&r.ticket) {
        Ok(v) => v,
        Err(e) => return fault_response(e),
    };
    let target = if provider == "quark" {
        match b
            .engine
            .scoped_account(provider, r.account.as_deref())
            .and_then(|e| {
                e.gopeed_quark_login_name(&r.ticket)
                    .and_then(|n| e.named_account(provider, &n))
            }) {
            Ok(e) => e,
            Err(e) => return fault_response(e),
        }
    } else {
        b.engine.clone()
    };
    if let Err(e) = target.configure_cloud_connections(&r.ticket, r.connections) {
        return fault_response(e);
    }
    let attempt = |consent| {
        target.gopeed_start(
            &r.ticket,
            consent,
            r.max_bytes.unwrap_or(u64::MAX),
            &b.cancel,
        )
    };
    let mut result = attempt(r.allow_save).await;
    if !r.allow_save
        && r.prompt_save
        && result
            .as_ref()
            .is_err_and(|e| matches!(e.code.as_str(), "SAVE_CONSENT_REQUIRED" | "TRAFFIC_QUOTA"))
    {
        let group = match b.engine.gopeed_group(&r.ticket) {
            Ok(v) => v,
            Err(e) => return fault_response(e),
        };
        let allowed = {
            let mut decisions = b.consents.lock().await;
            decisions.retain(|_, (_, t)| t.elapsed() < std::time::Duration::from_secs(600));
            if let Some((decision, _)) = decisions.get(&group) {
                *decision
            } else {
                let allowed = confirm_save().await;
                decisions.insert(group, (allowed, std::time::Instant::now()));
                allowed
            }
        };
        if allowed {
            result = attempt(true).await
        }
    }
    match result {
        Ok(v) => Json(json!(v)).into_response(),
        Err(e) if provider == "quark" && e.code == "AUTH_REQUIRED" => {
            match target.gopeed_quark_login_name(&r.ticket) {
                Ok(n) => (
                    StatusCode::CONFLICT,
                    Json(json!({"error":e,"login_site":"quark","login_account":n})),
                )
                    .into_response(),
                Err(e) => fault_response(e),
            }
        }
        Err(e) => super::serve::provider_error(e, Some(provider)),
    }
}
async fn confirm_save() -> bool {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = tokio::process::Command::new("osascript");
        c.args(["-e",r#"display dialog "允许将本次分享中选中的文件转存到自己的网盘并保留副本？123 云盘可能使用本人流量。" with title "Gopeed 网盘下载" buttons {"取消","允许转存"} default button "取消" cancel button "取消" giving up after 25"#]);
        c
    };
    #[cfg(windows)]
    let mut cmd = {
        let mut c = tokio::process::Command::new("powershell.exe");
        c.args(["-NoProfile","-Command","Add-Type -AssemblyName PresentationFramework; if ([System.Windows.MessageBox]::Show('Keep cloud copies of selected files from this share? This may use your own quota.','Gopeed','YesNo') -ne 'Yes') {exit 1}"]);
        c
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut cmd = {
        let mut c = tokio::process::Command::new("zenity");
        c.args(["--question","--title=Gopeed","--text=Keep cloud copies of selected files from this share? This may use your own quota."]);
        c
    };
    cmd.kill_on_drop(true).stdin(std::process::Stdio::null());
    let Ok(Ok(out)) = tokio::time::timeout(std::time::Duration::from_secs(27), cmd.output()).await
    else {
        return false;
    };
    #[cfg(target_os = "macos")]
    {
        out.status.success()
            && String::from_utf8_lossy(&out.stdout).contains("button returned:允许转存")
    }
    #[cfg(not(target_os = "macos"))]
    {
        out.status.success()
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    ticket: String,
}
pub async fn status(State(b): State<Arc<Bridge>>, Json(r): Json<Release>) -> Response {
    match b.engine.gopeed_status(&r.ticket) {
        Ok(v) => Json(v).into_response(),
        Err(e) => fault_response(e),
    }
}
pub async fn passcode() -> Option<String> {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = tokio::process::Command::new("osascript");
        c.args(["-e",r#"text returned of (display dialog "输入分享提取码或 MEGA 分享密钥" with title "Gopeed" default answer "" with hidden answer)"#]);
        c
    };
    #[cfg(windows)]
    let mut cmd = {
        let mut c = tokio::process::Command::new("powershell.exe");
        c.args(["-NoProfile","-Command","Add-Type -AssemblyName Microsoft.VisualBasic; [Console]::Write([Microsoft.VisualBasic.Interaction]::InputBox('Enter share passcode or MEGA link key','Gopeed'))"]);
        c
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut cmd = {
        let mut c = tokio::process::Command::new("zenity");
        c.args(["--password", "--title=Gopeed share passcode"]);
        c
    };
    cmd.kill_on_drop(true).stdin(std::process::Stdio::null());
    let out = tokio::time::timeout(std::time::Duration::from_secs(35), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() || out.stdout.len() > 1024 {
        return None;
    }
    let code = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (!code.is_empty()).then_some(code)
}
pub async fn release(State(b): State<Arc<Bridge>>, Json(r): Json<Release>) -> Response {
    match b.engine.gopeed_release(&r.ticket, &b.cancel).await {
        Ok(()) => Json(json!({"released":true})).into_response(),
        Err(e) => fault_response(e),
    }
}
// Single RFC 9110 range, half-open internally. End beyond EOF is clamped.
fn interval(header: Option<&str>, size: u64) -> Option<(u64, u64)> {
    let Some(v) = header else {
        return Some((0, size));
    };
    let (a, b) = v.strip_prefix("bytes=")?.split_once('-')?;
    let decimal = |s: &str| {
        if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) {
            None
        } else {
            s.parse::<u64>().ok()
        }
    };
    let (start, end) = if a.is_empty() {
        (size.saturating_sub(decimal(b)?), size)
    } else {
        (
            decimal(a)?,
            if b.is_empty() {
                size
            } else {
                decimal(b)?.saturating_add(1).min(size)
            },
        )
    };
    (start < end && end <= size).then_some((start, end))
}
pub async fn data(
    State(b): State<Arc<Bridge>>,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let size = match b.engine.gopeed_size(&id) {
        Ok(n) => n,
        Err(e) => return fault_response(e),
    };
    let tag = format!("\"dl-{id}\"");
    let range = if headers
        .get(header::IF_RANGE)
        .is_some_and(|h| h.as_bytes() != tag.as_bytes())
    {
        None
    } else {
        headers.get(header::RANGE)
    };
    let Some((start, end)) = interval(range.map(|v| v.to_str().unwrap_or("")), size) else {
        return Response::builder()
            .status(StatusCode::RANGE_NOT_SATISFIABLE)
            .header(header::CONTENT_RANGE, format!("bytes */{size}"))
            .body(Body::empty())
            .unwrap();
    };
    let mut resp = Response::builder()
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, tag)
        .header(header::CONTENT_LENGTH, end - start)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CACHE_CONTROL, "private, no-store");
    if range.is_some() {
        resp = resp.status(StatusCode::PARTIAL_CONTENT).header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{}/{size}", end - 1),
        )
    }
    if size == 0
        && let Err(e) = b.engine.gopeed_read(&id, 0, 0, &b.cancel).await
    {
        return fault_response(e);
    }
    if method == Method::HEAD || size == 0 {
        return resp.body(Body::empty()).unwrap();
    }
    use futures_util::StreamExt;
    // Keep a short bounded pipeline even when Gopeed only opens a single
    // connection. Dropping the response cancels queued reads. An admitted
    // block may still finish and populate the cache for the next request.
    let block = dl_core::pan::gopeed::BLOCK;
    let stream = futures_util::stream::iter(start / block..end.div_ceil(block))
        .map(move |index| {
            let b = b.clone();
            let id = id.clone();
            async move {
                b.engine
                    .gopeed_read(&id, start.max(index * block), end, &b.cancel)
                    .await
                    .map(Bytes::from)
                    .map_err(|e| std::io::Error::other(e.code.clone()))
            }
        })
        .buffered(3);
    resp.body(Body::from_stream(stream)).unwrap_or_else(|_| {
        failure(
            StatusCode::INTERNAL_SERVER_ERROR,
            "BRIDGE_ERROR",
            "Invalid file response",
        )
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn byte_ranges() {
        assert_eq!(interval(Some("bytes=1-2"), 5), Some((1, 3)));
        assert_eq!(interval(Some("bytes=-8"), 5), Some((0, 5)));
        assert_eq!(interval(Some("bytes=3-"), 5), Some((3, 5)));
        for r in [
            "bytes=-0",
            "bytes=3-1",
            "bytes=5-",
            "bytes=0-2,3-4",
            "bytes=+1-2",
        ] {
            assert_eq!(interval(Some(r), 5), None)
        }
    }
}
