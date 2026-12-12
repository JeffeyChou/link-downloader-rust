//! Share a single user-visible login session per site across simultaneous tasks.
use crate::{
    login as cli_login,
    serve::{Bridge, failure},
};
use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use dl_core::model::Fault;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
pub type Sessions = tokio::sync::Mutex<HashMap<String, (String, Value, Instant)>>;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    account: Option<String>,
    site: String,
    id: Option<String>,
    #[serde(default)]
    browser: bool,
}
async fn display(path: &str) -> Result<(), Fault> {
    #[cfg(target_os = "macos")]
    let mut cmd = tokio::process::Command::new("open");
    #[cfg(windows)]
    let mut cmd = {
        let mut c = tokio::process::Command::new("rundll32.exe");
        c.arg("url.dll,FileProtocolHandler");
        c
    };
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut cmd = tokio::process::Command::new("xdg-open");
    let status = cmd
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .map_err(|e| Fault::io("login", e))?;
    if status.success() {
        Ok(())
    } else {
        Err(Fault::new(
            "QR_UNAVAILABLE",
            "login",
            "Could not open QR viewer",
        ))
    }
}
#[derive(Default)]
pub(crate) struct Windows(tokio::sync::Mutex<BTreeMap<String, Window>>);
struct Window {
    view: Value,
    actions: tokio::sync::mpsc::Sender<Action>,
    created: Instant,
}
#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    Status,
    Scan,
    Browser,
    Cancel,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WindowRequest {
    action: Action,
}
fn site_name(site: &str) -> &str {
    match site {
        "quark" => "夸克网盘",
        "baidu" => "百度网盘",
        "123" => "123 云盘",
        "wechat" => "腾讯元宝",
        "douyin" => "抖音",
        "xiaohongshu" => "小红书",
        "bilibili" => "哔哩哔哩",
        "instagram" => "Instagram",
        "youtube" => "YouTube",
        "x" => "X",
        s => s,
    }
}
pub(crate) async fn window_page() -> Response {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let html = include_str!("login_window.html").replace("NONCE_VALUE", &nonce);
    let csp = format!(
        "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'nonce-{nonce}'; img-src data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"
    );
    (
        [
            ("content-type", "text/html; charset=utf-8"),
            ("cache-control", "no-store"),
            ("referrer-policy", "no-referrer"),
            ("x-content-type-options", "nosniff"),
            ("content-security-policy", &csp),
        ],
        html,
    )
        .into_response()
}
pub(crate) async fn window_action(
    State(b): State<Arc<Bridge>>,
    headers: axum::http::HeaderMap,
    Json(req): Json<WindowRequest>,
) -> Response {
    let key = headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .unwrap_or("");
    let mut windows = b.windows.0.lock().await;
    windows.retain(|_, w| w.created.elapsed() < Duration::from_secs(1200));
    let Some(window) = windows.get_mut(key) else {
        return failure(StatusCode::NOT_FOUND, "NOT_FOUND", "Login window expired");
    };
    let state = window.view["state"].as_str().unwrap_or("");
    let permitted = match req.action {
        Action::Status => true,
        Action::Scan => {
            window.view["can_scan"] == true && matches!(state, "choose" | "qr_unavailable")
        }
        Action::Browser => matches!(state, "choose" | "preparing" | "qr" | "qr_unavailable"),
        Action::Cancel => !matches!(state, "ready" | "failed" | "cancelled"),
    };
    if req.action != Action::Status && permitted && window.actions.try_send(req.action).is_ok() {
        window.view["state"] = json!("switching");
        window.view["png"] = Value::Null;
        window.view["message"] = json!("正在处理你的选择…");
    }
    ([("cache-control", "no-store")], Json(window.view.clone())).into_response()
}
async fn show_state(b: &Bridge, key: &str, state: &str, message: &str, png: Option<String>) {
    if let Some(w) = b.windows.0.lock().await.get_mut(key) {
        w.view["state"] = json!(state);
        w.view["message"] = json!(message);
        w.view["png"] = json!(png);
    }
}
fn cancelled() -> Fault {
    Fault::new("LOGIN_CANCELLED", "login", "用户已取消登录")
}
async fn qr_action(
    b: &Bridge,
    engine: &dl_core::Engine,
    site: &str,
    key: &str,
    rx: &mut tokio::sync::mpsc::Receiver<Action>,
) -> Result<Action, Fault> {
    use base64::Engine as _;
    let dir = tempfile::tempdir().map_err(|e| Fault::io("login", e))?;
    let path = dir.path().join("login.png");
    let cancel = b.cancel.child_token();
    let qr = cli_login::run(engine, site, false, None, Some(&path), cancel.clone());
    tokio::pin!(qr);
    show_state(
        b,
        key,
        "preparing",
        "正在向服务商申请二维码。你也可以直接改用浏览器登录。",
        None,
    )
    .await;
    let mut shown = false;
    loop {
        tokio::select! {
            biased;
            action=rx.recv()=>{
                cancel.cancel();let result=qr.await;
                if result.is_ok(){return Ok(Action::Status)}
                return match action{Some(Action::Browser)=>Ok(Action::Browser),_=>Err(cancelled())}
            }
            result=&mut qr=>{
                if result.is_ok(){return Ok(Action::Status)}
                if b.cancel.is_cancelled(){return Err(Fault::cancelled())}
                show_state(b,key,"qr_unavailable","二维码已失效或当前不可用。可以重新扫码，也可以改用浏览器登录。",None).await;
                return rx.recv().await.ok_or_else(cancelled)
            }
            _=tokio::time::sleep(Duration::from_millis(120)),if !shown=>{
                if let Ok(data)=std::fs::read(&path) && data.len()<=1024*1024 && data.starts_with(b"\x89PNG\r\n\x1a\n"){
                    show_state(b,key,"qr","请用对应服务商的 App 扫码，并在手机上确认。也可以改用浏览器登录。",Some(base64::engine::general_purpose::STANDARD.encode(data))).await;
                    shown=true;
                }
            }
        }
    }
}
async fn choose(
    b: &Bridge,
    engine: &dl_core::Engine,
    site: &str,
    key: &str,
    rx: &mut tokio::sync::mpsc::Receiver<Action>,
) -> Result<(), Fault> {
    let url = format!("http://127.0.0.1:{}/v1/gopeed/login-window#{key}", b.port);
    display(&url).await?;
    let mut action = rx.recv().await.ok_or_else(cancelled)?;
    loop {
        match action {
            Action::Status => return Ok(()),
            Action::Cancel => return Err(cancelled()),
            Action::Scan => action = qr_action(b, engine, site, key, rx).await?,
            Action::Browser => {
                show_state(
                    b,
                    key,
                    "browser",
                    "请在新打开的官方独立浏览器中完成登录。确认后可以返回 Gopeed。",
                    None,
                )
                .await;
                let cancel = b.cancel.child_token();
                let login = cli_login::run(engine, site, true, None, None, cancel.clone());
                tokio::pin!(login);
                return tokio::select! {r=&mut login=>r.map(|_|()),_=rx.recv()=>{cancel.cancel();let r=login.await;if r.is_ok(){Ok(())}else{Err(cancelled())}}};
            }
        }
    }
}
async fn interactive(
    b: &Bridge,
    engine: &dl_core::Engine,
    site: &str,
    browser: bool,
) -> Result<(), Fault> {
    if browser {
        return cli_login::run(engine, site, true, None, None, b.cancel.child_token())
            .await
            .map(|_| ());
    }
    let key = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let (tx, mut rx) = tokio::sync::mpsc::channel(2);
    let can_scan = !matches!(site, "instagram" | "x" | "youtube");
    let account = if site == "quark" {
        Some(engine.quark_login_name()?)
    } else {
        None
    };
    let view = json!({"site_name":site_name(site),"account":account,"can_scan":can_scan,"state":"choose","message":if can_scan{"此资源需要登录。请选择扫码登录，或在独立浏览器中使用网站提供的登录方式。"}else{"此网站支持浏览器登录。点击下方按钮打开官方独立窗口。"}});
    {
        let mut windows = b.windows.0.lock().await;
        windows.retain(|_, w| w.created.elapsed() < Duration::from_secs(1200));
        windows.insert(
            key.clone(),
            Window {
                view,
                actions: tx,
                created: Instant::now(),
            },
        );
    }
    let result = tokio::select! {
        _=b.cancel.cancelled()=>Err(Fault::cancelled()),
        r=tokio::time::timeout(Duration::from_secs(900),choose(b,engine,site,&key,&mut rx))=>r.unwrap_or_else(|_|Err(Fault::new("LOGIN_TIMEOUT","login","登录提示已超时，请重新登录")))
    };
    let (state, msg) = match &result {
        Ok(()) => (
            "ready",
            "登录成功。可以关闭此页并返回 Gopeed；如果原任务已暂停，点继续即可。",
        ),
        Err(e) if e.code == "LOGIN_CANCELLED" => ("cancelled", "登录已取消。可以关闭此页。"),
        Err(_) => ("failed", "登录未完成。请回到 Gopeed 重试。"),
    };
    show_state(b, &key, state, msg, None).await;
    result
}
pub async fn login(State(b): State<Arc<Bridge>>, Json(req): Json<Request>) -> Response {
    if b.engine.site_session_status(&req.site).is_err() {
        return failure(
            StatusCode::BAD_REQUEST,
            "INVALID_ARGUMENT",
            "Unknown login site",
        );
    }
    // An in-flight login keeps its target even when another client changes
    // the active alias. Poll the original session by its opaque ID.
    if let Some(wanted) = &req.id {
        let sessions = b.logins.lock().await;
        for (key, (id, status, _)) in sessions.iter() {
            let matches_site = if req.site == "quark" {
                key.strip_prefix("quark:")
                    .is_some_and(|n| req.account.as_deref().is_none_or(|a| a == n))
            } else {
                key == &req.site && req.account.is_none()
            };
            if matches_site && wanted == id {
                return Json(json!({"id":id,"status":status})).into_response();
            }
        }
        return failure(StatusCode::NOT_FOUND, "NOT_FOUND", "Login session expired");
    }
    let target = match b
        .engine
        .scoped_account(&req.site, req.account.as_deref())
        .and_then(|e| {
            if req.site == "quark" {
                e.quark_login_target()
            } else {
                Ok(e)
            }
        }) {
        Ok(e) => e,
        Err(e) => return super::serve::fault_response(e),
    };
    let key = if req.site == "quark" {
        match target.quark_login_name() {
            Ok(n) => format!("quark:{n}"),
            Err(e) => return super::serve::fault_response(e),
        }
    } else {
        req.site.clone()
    };
    let mut sessions = b.logins.lock().await;
    sessions.retain(|_, (_, _, started)| started.elapsed() < Duration::from_secs(1200));
    if let Some((id, status, started)) = sessions.get(&key)
        && status["state"] == "waiting"
        && started.elapsed() < Duration::from_secs(960)
    {
        return Json(json!({"id":id,"status":status})).into_response();
    }
    let id = uuid::Uuid::new_v4().to_string();
    let waiting = json!({"state":"waiting"});
    sessions.insert(key.clone(), (id.clone(), waiting.clone(), Instant::now()));
    drop(sessions);
    let copy = id.clone();
    tokio::spawn(async move {
        let status = match interactive(&b, &target, &req.site, req.browser).await {
            Ok(()) => json!({"state":"ready"}),
            Err(e) => json!({"state":"failed","code":e.code,"message":e.message}),
        };
        if let Some((current, s, _)) = b.logins.lock().await.get_mut(&key)
            && *current == copy
        {
            *s = status
        }
    });
    Json(json!({"id":id,"status":waiting})).into_response()
}
