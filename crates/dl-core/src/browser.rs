//! Explicit browser login using a fresh Chromium profile, never a user's regular profile.
use crate::{
    Engine,
    auth::validate_and_store,
    model::Fault,
    sites::{Site, session::SessionCookie},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{Message, protocol::WebSocketConfig},
};
use tokio_util::sync::CancellationToken;

fn fault(code: &str, message: &str) -> Fault {
    Fault::new(code, "browser_login", message)
}
fn protocol_error() -> Fault {
    fault(
        "BROWSER_PROTOCOL_ERROR",
        "Could not communicate with the dedicated login browser",
    )
}

/// Returns an installed Chromium-family executable. No downloads or shell commands.
pub fn find_browser(explicit: Option<&Path>) -> Result<PathBuf, Fault> {
    let configured = std::env::var_os("DL_BROWSER").map(PathBuf::from);
    if let Some(path) = explicit.or(configured.as_deref()) {
        if path.is_file() {
            return std::fs::canonicalize(path).map_err(|e| Fault::io("browser_login", e));
        }
        return Err(fault(
            "BROWSER_NOT_FOUND",
            "--browser-path must point to a Chrome, Chromium or Edge executable",
        ));
    }
    let mut paths = Vec::new();
    #[cfg(target_os = "macos")]
    {
        for app in [
            "Google Chrome.app/Contents/MacOS/Google Chrome",
            "Chromium.app/Contents/MacOS/Chromium",
            "Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
        ] {
            paths.push(PathBuf::from("/Applications").join(app));
            if let Some(home) = std::env::var_os("HOME") {
                paths.push(PathBuf::from(home).join("Applications").join(app));
            }
        }
    }
    #[cfg(windows)]
    for base in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"]
        .iter()
        .filter_map(std::env::var_os)
    {
        for executable in [
            "Google/Chrome/Application/chrome.exe",
            "Microsoft/Edge/Application/msedge.exe",
            "Chromium/Application/chrome.exe",
        ] {
            paths.push(PathBuf::from(&base).join(executable));
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path).filter(|p| p.is_absolute()) {
            for name in [
                "google-chrome",
                "google-chrome-stable",
                "chromium",
                "chromium-browser",
                "microsoft-edge",
                "msedge.exe",
                "chrome.exe",
            ] {
                paths.push(directory.join(name));
            }
        }
    }
    paths.into_iter().find(|p| p.is_file()).ok_or_else(|| fault("BROWSER_NOT_FOUND","Install Chrome/Chromium/Edge or provide --browser-path. Terminal QR login is still available."))
}
struct Browser {
    child: Child,
    profile: Option<TempDir>,
}
impl Browser {
    fn launch(
        executable: &Path,
        home: &Path,
        initial_url: &str,
        headless: bool,
    ) -> Result<Self, Fault> {
        let profile = tempfile::Builder::new()
            .prefix("browser-login-")
            .tempdir_in(home)
            .map_err(|e| Fault::io("browser_login", e))?;
        let mut command = Command::new(executable);
        if headless {
            command.args(["--headless=new", "--window-size=1100,800", "--mute-audio"]);
        }
        command
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .args([
                "--remote-debugging-address=127.0.0.1",
                "--remote-debugging-port=0",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-sync",
                "--new-window",
                initial_url,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let child = command.spawn().map_err(|_| {
            fault(
                "BROWSER_START_FAILED",
                "Could not start the selected browser executable",
            )
        })?;
        Ok(Self {
            child,
            profile: Some(profile),
        })
    }
    async fn connect(&mut self) -> Result<Cdp, Fault> {
        let file = self
            .profile
            .as_ref()
            .expect("profile present")
            .path()
            .join("DevToolsActivePort");
        let address = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                self.alive()?;
                if let Ok(bytes) = std::fs::read(&file)
                    && bytes.len() <= 4096
                    && let Ok(text) = std::str::from_utf8(&bytes)
                    && let Ok(address) = websocket_address(text)
                {
                    return Ok::<_, Fault>(address);
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .map_err(|_| {
            fault(
                "BROWSER_START_FAILED",
                "Dedicated browser did not become ready",
            )
        })??;
        Cdp::connect(&address).await
    }
    fn alive(&mut self) -> Result<(), Fault> {
        if self
            .child
            .try_wait()
            .map_err(|e| Fault::io("browser_login", e))?
            .is_some()
        {
            return Err(fault(
                "BROWSER_CLOSED",
                "Login browser was closed before login completed",
            ));
        }
        Ok(())
    }
    fn stop(&mut self) {
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            return;
        }
        #[cfg(unix)]
        {
            // The process group was created specifically for this temporary browser.
            // The unreaped child PID cannot be reused while we terminate its group.
            unsafe {
                libc::kill(-(self.child.id() as i32), libc::SIGKILL);
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
    fn cleanup(mut self) -> Result<(), Fault> {
        self.stop();
        if let Some(profile) = self.profile.take() {
            let path = profile.path().to_path_buf();
            profile.close().map_err(|_| fault("BROWSER_CLEANUP_FAILED", &format!("Could not remove dedicated profile at {}; close that browser and remove this directory. Credentials may already be saved.",path.display())))?;
        }
        Ok(())
    }
}
impl Drop for Browser {
    fn drop(&mut self) {
        self.stop();
    }
}

fn websocket_address(file: &str) -> Result<String, Fault> {
    let mut lines = file.lines();
    let port = lines
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|p| *p > 0)
        .ok_or_else(protocol_error)?;
    let path = lines.next().ok_or_else(protocol_error)?;
    let id = path
        .strip_prefix("/devtools/browser/")
        .filter(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
        .ok_or_else(protocol_error)?;
    // Neither a browser-provided host nor an arbitrary websocket URL is trusted.
    Ok(format!("ws://127.0.0.1:{port}/devtools/browser/{id}"))
}
struct Cdp {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next: u64,
}
impl Cdp {
    async fn connect(address: &str) -> Result<Self, Fault> {
        let config = WebSocketConfig::default()
            .max_message_size(Some(1024 * 1024))
            .max_frame_size(Some(1024 * 1024));
        let (socket, _) =
            tokio_tungstenite::connect_async_with_config(address, Some(config), false)
                .await
                .map_err(|_| protocol_error())?;
        Ok(Self { socket, next: 0 })
    }
    async fn call(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<Value, Fault> {
        self.next += 1;
        let id = self.next;
        let mut request = json!({"id":id,"method":method,"params":params});
        if let Some(session) = session {
            request["sessionId"] = json!(session);
        }
        tokio::time::timeout(Duration::from_secs(10), async {
            self.socket
                .send(Message::Text(request.to_string().into()))
                .await
                .map_err(|_| protocol_error())?;
            while let Some(message) = self.socket.next().await {
                match message.map_err(|_| protocol_error())? {
                    Message::Text(text) => {
                        let v: Value = serde_json::from_str(&text).map_err(|_| protocol_error())?;
                        if v["id"].as_u64() == Some(id) {
                            if v.get("error").is_some() {
                                return Err(protocol_error());
                            }
                            return v.get("result").cloned().ok_or_else(protocol_error);
                        }
                    }
                    Message::Close(_) => {
                        return Err(fault("BROWSER_CLOSED", "Login browser connection closed"));
                    }
                    _ => {}
                }
            }
            Err(protocol_error())
        })
        .await
        .map_err(|_| {
            fault(
                "BROWSER_TIMEOUT",
                "Browser did not answer within ten seconds",
            )
        })?
    }
    async fn attach(&mut self, site: Site) -> Result<Option<String>, Fault> {
        let origin = reqwest::Url::parse(site.login_url()).unwrap().origin();
        let targets = self.call("Target.getTargets", json!({}), None).await?;
        let target = targets["targetInfos"]
            .as_array()
            .ok_or_else(protocol_error)?
            .iter()
            .find(|t| {
                t["type"] == "page"
                    && t["url"]
                        .as_str()
                        .and_then(|u| reqwest::Url::parse(u).ok())
                        .is_some_and(|u| {
                            u.origin() == origin
                                || (site == Site::Xiaohongshu
                                    && u.origin().ascii_serialization()
                                        == "https://www.rednote.com")
                        })
            });
        let Some(id) = target.and_then(|t| t["targetId"].as_str()) else {
            return Ok(None);
        };
        let result = self
            .call(
                "Target.attachToTarget",
                json!({"targetId":id,"flatten":true}),
                None,
            )
            .await?;
        Ok(Some(
            result["sessionId"]
                .as_str()
                .ok_or_else(protocol_error)?
                .to_owned(),
        ))
    }
    async fn cookies(&mut self, site: Site, session: &str) -> Result<Value, Fault> {
        let mut urls = vec![site.login_url()];
        if site == Site::Xiaohongshu {
            urls.push("https://www.rednote.com/")
        }
        self.call("Network.getCookies", json!({"urls":urls}), Some(session))
            .await
    }
    async fn evaluate(&mut self, session: &str, expression: &str) -> Result<Value, Fault> {
        let result = self
            .call(
                "Runtime.evaluate",
                json!({"expression":expression,"returnByValue":true,"awaitPromise":true}),
                Some(session),
            )
            .await?;
        Ok(result["result"]["value"].clone())
    }
    async fn qr(&mut self, site: Site, session: &str) -> Result<Option<String>, Fault> {
        // Restrict screenshots to login UI. Marketing and download QR codes on
        // the same page must never be presented as an authorization challenge.
        let clip = self
            .evaluate(
                session,
                r#"(() => {
            if(document.title.includes('验证码中间页')) return 'challenge';
            const selectors = ['iframe[src*="open.weixin.qq.com/connect/"]',
                '[class*="login"] [class*="qrcode"] img','[class*="login"] img[class*="qr"]',
                '[class*="login"] canvas','[class*="login"] img[src^="data:image/"]',
                '[role="dialog"] canvas','[class*="login"] [class*="qr-code"]'];
            for(const e of document.querySelectorAll(selectors.join(','))){
                const r=e.getBoundingClientRect();
                if(r.width>=80 && r.height>=80 && r.width<=600 && r.height<=650){
                    return {x:r.x+scrollX,y:r.y+scrollY,width:r.width,height:r.height,scale:1};
                }
            }
            return null;
        })()"#,
            )
            .await?;
        if clip == "challenge" {
            return Err(fault(
                "SITE_CHALLENGE",
                &format!(
                    "Complete the provider challenge using dl login {} --browser",
                    site.key()
                ),
            ));
        }
        if clip.is_object() {
            let result = self
                .call(
                    "Page.captureScreenshot",
                    json!({"format":"png","clip":clip,"captureBeyondViewport":false}),
                    Some(session),
                )
                .await?;
            use base64::Engine as _;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(result["data"].as_str().ok_or_else(protocol_error)?)
                .map_err(|_| protocol_error())?;
            for qr in crate::passport::decode_qrs(&bytes)? {
                if login_qr(site, &qr) {
                    return Ok(Some(qr));
                }
            }
        }
        self.evaluate(session,r#"(() => {
            const visible = e => e.getBoundingClientRect().width && e.getBoundingClientRect().height;
            const controls = [...document.querySelectorAll('button,a,[role=button],span,div.login-btn')].filter(visible);
            const control = controls.find(e => ['扫码登录','微信登录'].includes(e.innerText?.trim())) ||
                controls.find(e => ['登录','登录/注册','立即登录','Log in','Login','Sign in'].includes(e.innerText?.trim()));
            if (control) control.click();
        })()"#).await?;
        Ok(None)
    }
}
fn login_qr(site: Site, qr: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(qr) else {
        return false;
    };
    let host = u.host_str().unwrap_or("");
    let auth_path = format!("{}?{}", u.path(), u.query().unwrap_or("")).to_ascii_lowercase();
    let login = auth_path.contains("login") || auth_path.contains("passport");
    match site {
        Site::Wechat => {
            matches!(host, "weixin.qq.com" | "open.weixin.qq.com")
                && (u.path().starts_with("/x/") || u.path().starts_with("/connect/"))
                && matches!(u.scheme(), "http" | "https")
        }
        Site::Douyin => {
            matches!(u.scheme(), "https" | "snssdk1128")
                && ((site.cookie_domain(host) && (login || host == "v.douyin.com"))
                    || (u.scheme() == "snssdk1128" && login))
        }
        Site::Xiaohongshu => {
            matches!(u.scheme(), "https" | "xhsdiscover")
                && ((site.cookie_domain(host) || host == "xhslink.com")
                    && (login || host == "xhslink.com")
                    || (u.scheme() == "xhsdiscover" && (login || host == "login")))
        }
        _ => false,
    }
}
fn scoped_snapshot(site: Site, result: &Value) -> Result<Vec<SessionCookie>, Fault> {
    let url = reqwest::Url::parse(site.login_url()).unwrap();
    let host = url.host_str().unwrap();
    let mut cookies = Vec::new();
    for value in result["cookies"].as_array().ok_or_else(protocol_error)? {
        let domain = value["domain"].as_str().unwrap_or("");
        let name = value["name"].as_str().unwrap_or("");
        if name.is_empty() || value.get("partitionKey").is_some() {
            continue;
        }
        let domain = if site.cookie_domain(domain.trim_start_matches('.')) {
            domain
        } else if site == Site::Wechat && domain == ".tencent.com" && host.ends_with(domain) {
            host
        } else {
            continue;
        };
        cookies.push(SessionCookie {
            name: name.into(),
            value: value["value"].as_str().ok_or_else(protocol_error)?.into(),
            domain: domain.into(),
            path: value["path"].as_str().ok_or_else(protocol_error)?.into(),
            secure: true,
            http_only: value["httpOnly"] == true,
            expires: value["expires"].as_f64(),
        });
    }
    Ok(cookies)
}
fn scoped_cookies(result: &Value) -> Result<BTreeMap<String, String>, Fault> {
    let mut jar = BTreeMap::new();
    for cookie in result["cookies"].as_array().ok_or_else(protocol_error)? {
        let domain = cookie["domain"].as_str().unwrap_or("");
        let name = cookie["name"].as_str().unwrap_or("");
        let value = cookie["value"].as_str().unwrap_or("");
        if !matches!(domain, ".quark.cn")
            || cookie["path"] != "/"
            || !matches!(name, "__pus" | "__puus" | "__kp" | "__kps" | "__ktd")
            || value.is_empty()
        {
            continue;
        }
        if value.len() > 16384
            || value.contains(';')
            || reqwest::header::HeaderValue::from_str(value).is_err()
        {
            return Err(protocol_error());
        }
        if let Some(old) = jar.insert(name.to_owned(), value.to_owned())
            && old != value
        {
            return Err(fault(
                "AUTH_COOKIE_AMBIGUOUS",
                "Browser returned conflicting Quark login cookies; retry in a fresh login session",
            ));
        }
    }
    Ok(jar)
}
impl Engine {
    /// Opens only the explicitly selected executable with a private ephemeral profile.
    pub async fn login_browser(
        &self,
        site: &str,
        executable: &Path,
        qr_only: bool,
        show_qr: impl Fn(&str) -> Result<(), Fault>,
        cancel: CancellationToken,
    ) -> Result<(), Fault> {
        let site = Site::named(site)?;
        if cancel.is_cancelled() {
            return Err(Fault::cancelled());
        }
        let mut browser = Browser::launch(executable, &self.store.home, site.login_url(), qr_only)?;
        let result = tokio::select! {
            biased;
            _=cancel.cancelled()=>Err(Fault::cancelled()),
            result=tokio::time::timeout(Duration::from_secs(600),async {
                let mut cdp=browser.connect().await?;
                let client=reqwest::Client::builder().user_agent("Mozilla/5.0 Chrome/130.0.0.0 Safari/537.36")
                    .redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(20)).build().map_err(|_|protocol_error())?;
                let started=std::time::Instant::now();
                let mut last_qr=String::new();
                loop {
                    browser.alive()?;
                    if qr_only && last_qr.is_empty() && started.elapsed()>Duration::from_secs(45){
                        return Err(fault("QR_UNAVAILABLE",&format!("No login QR found. Run dl login {} --browser",site.key())))
                    }
                    if let Some(session)=cdp.attach(site).await?{
                        let raw=cdp.cookies(site,&session).await?;
                        if site==Site::Quark{
                            let jar=scoped_cookies(&raw)?;
                            if jar.contains_key("__pus"){
                                validate_and_store(self,&client,jar,"https://pan.quark.cn","https://drive-pc.quark.cn/1/clouddrive",&cancel).await?;
                                return Ok(())
                            }
                        }else if site==Site::Pan123{
                            let token=cdp.evaluate(&session,r#"(()=>{if(location.origin!=='https://www.123pan.com')return null;const t=localStorage.getItem('authorToken');if(!t)return null;try{return JSON.parse(t)}catch{return t}})()"#).await?;
                            if let Some(t)=token.as_str().filter(|s|!s.is_empty()){
                                crate::pan::pan123::save_token(self,&client,t.trim_start_matches("Bearer ").into()).await?;
                                return Ok(())
                            }
                        }else{
                            let cookies=scoped_snapshot(site,&raw)?;
                            let has=|name:&str|cookies.iter().any(|c|c.name==name && !c.value.is_empty());
                            let authenticated=match site{
                                Site::Instagram=>has("sessionid"),Site::X=>has("auth_token"),Site::Youtube=>has("LOGIN_INFO") && (has("SID")||has("__Secure-3PSID")),
                                Site::Douyin=>has("sessionid") || has("sessionid_ss"),
                                Site::Xiaohongshu=>has("web_session") && cdp.evaluate(&session,r#"[...document.querySelectorAll('a[href*="/user/profile/"]')].some(a=>['我','Me'].includes(a.innerText.trim()))"#).await?==true,
                                Site::Wechat=>!cookies.is_empty() && cdp.evaluate(&session,"location.origin==='https://yuanbao.tencent.com' && fetch('/api/getuserinfo').then(r=>r.status===200)").await?==true,
                                Site::Baidu=>has("BDUSS"),
                                Site::Bilibili=>has("SESSDATA"),
                                _=>false,
                            };
                            if authenticated && (!qr_only || !last_qr.is_empty()){
                                self.import_site_session(site.key(),cookies)?;
                                return Ok(())
                            }
                            if qr_only && let Some(qr)=cdp.qr(site,&session).await? && qr!=last_qr{
                                show_qr(&qr)?;
                                last_qr=qr;
                            }
                        }
                        cdp.call("Target.detachFromTarget",json!({"sessionId":session}),None).await?;
                    }
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            })=>result.unwrap_or_else(|_|Err(fault("BROWSER_TIMEOUT","Browser login expired after ten minutes; run login again"))),
        };
        let cleanup = browser.cleanup();
        match result {
            Ok(()) => cleanup,
            Err(mut e) => {
                if let Err(cleanup) = cleanup {
                    e.cause_chain.push(cleanup.message.clone());
                }
                Err(e)
            }
        }
    }
}

impl Engine {
    /// Inspect only a new temporary user profile. Navigate over the existing
    /// loopback CDP channel so signed page URLs stay out of the command line.
    pub(crate) async fn rendered_media(
        &self,
        url: &reqwest::Url,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, Fault> {
        let mut browser =
            Browser::launch(&find_browser(None)?, self.data_dir(), "about:blank", true)?;
        let inspect = async {
            let mut cdp = browser.connect().await?;
            let targets = cdp.call("Target.getTargets", json!({}), None).await?;
            let page = targets["targetInfos"]
                .as_array()
                .and_then(|v| {
                    v.iter()
                        .find(|t| t["type"] == "page" && t["url"] == "about:blank")
                })
                .ok_or_else(protocol_error)?;
            let attach = cdp
                .call(
                    "Target.attachToTarget",
                    json!({"targetId":page["targetId"],"flatten":true}),
                    None,
                )
                .await?;
            let session = attach["sessionId"].as_str().ok_or_else(protocol_error)?;
            cdp.call(
                "Browser.setDownloadBehavior",
                json!({"behavior":"deny"}),
                None,
            )
            .await?;
            cdp.call("Page.navigate", json!({"url":url.as_str()}), Some(session))
                .await?;
            for _ in 0..12 {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let rows=cdp.evaluate(session,r#"(() => {
                    const tags=Array.from(document.querySelectorAll("video,audio,source"),e=>e.currentSrc||e.src);
                    const requests=performance.getEntriesByType("resource").map(e=>e.name)
                      .filter(s=>/\.(mp4|webm|m4a|mp3|ogg|m3u8)(?:[?#]|$)/i.test(s));
                    return [...new Set([...tags,...requests])].filter(s=>/^https?:/.test(s)&&s.length<=8192).slice(0,100);
                })()"#).await?;
                if let Some(values) = rows.as_array()
                    && !values.is_empty()
                {
                    return Ok(values
                        .iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect());
                }
            }
            Ok(Vec::new())
        };
        let result = tokio::select! {_=cancel.cancelled()=>Err(Fault::cancelled()),r=tokio::time::timeout(Duration::from_secs(18),inspect)=>r.map_err(|_|fault("BROWSER_TIMEOUT","Page media discovery timed out"))?};
        browser.cleanup()?;
        result
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn endpoint_and_cookie_scope_are_strict() {
        assert_eq!(
            websocket_address("9222\n/devtools/browser/abc-123\n").unwrap(),
            "ws://127.0.0.1:9222/devtools/browser/abc-123"
        );
        for input in [
            "0\n/devtools/browser/a",
            "22\nws://evil/",
            "22\n/devtools/browser/a?host=evil",
        ] {
            assert!(websocket_address(input).is_err());
        }
        let jar = scoped_cookies(&json!({"cookies":[
            {"name":"__pus","value":"valid","domain":".quark.cn","path":"/"},
            {"name":"__puus","value":"bad","domain":"evil.quark.cn","path":"/"},
            {"name":"secret","value":"bad","domain":".quark.cn","path":"/"},
            {"name":"__kp","value":"bad","domain":"pan.quark.cn","path":"/other"}
        ]}))
        .unwrap();
        assert_eq!(jar.len(), 1);
        assert_eq!(jar["__pus"], "valid");
        assert!(scoped_cookies(&json!({"cookies":[{"name":"__pus","value":"a\r\nInjected: yes","domain":".quark.cn","path":"/"}]})).is_err());
    }
    #[tokio::test]
    async fn cancelled_before_launch_does_not_spawn_or_change_account() {
        let home = tempfile::tempdir().unwrap();
        let engine = Engine::open(home.path()).unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert_eq!(
            engine
                .login_browser(
                    "quark",
                    Path::new("/nonexistent"),
                    false,
                    |_| Ok(()),
                    cancel
                )
                .await
                .unwrap_err()
                .code,
            "CANCELLED"
        );
        assert!(engine.quark_cookie().unwrap().is_empty());
        assert!(!std::fs::read_dir(home.path()).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("browser-login-")
        }));
    }
    #[tokio::test]
    async fn cdp_reads_only_quark_url_and_does_not_echo_remote_errors() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("ws://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
            for method in [
                "Target.getTargets",
                "Target.attachToTarget",
                "Network.getCookies",
                "Target.detachFromTarget",
                "Bad.method",
            ] {
                let message = ws.next().await.unwrap().unwrap();
                let request: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
                assert_eq!(request["method"], method);
                let result = match method {
                    "Target.getTargets" => {
                        json!({"targetInfos":[{"type":"page","targetId":"evil","url":"https://pan.quark.cn.evil/"},{"type":"page","targetId":"page","url":"https://pan.quark.cn/"}]})
                    }
                    "Target.attachToTarget" => {
                        assert_eq!(request["params"]["targetId"], "page");
                        json!({"sessionId":"session"})
                    }
                    "Network.getCookies" => {
                        assert_eq!(request["params"]["urls"], json!(["https://pan.quark.cn/"]));
                        assert_eq!(request["sessionId"], "session");
                        json!({"cookies":[{"name":"__pus","value":"test-cookie","domain":".quark.cn","path":"/"}]})
                    }
                    _ => json!({}),
                };
                ws.send(Message::Text(
                    json!({"method":"some.unrelated.event"}).to_string().into(),
                ))
                .await
                .unwrap();
                let response = if method == "Bad.method" {
                    json!({"id":request["id"],"error":{"message":"private-cookie-must-not-leak"}})
                } else {
                    json!({"id":request["id"],"result":result})
                };
                ws.send(Message::Text(response.to_string().into()))
                    .await
                    .unwrap();
            }
        });
        let mut cdp = Cdp::connect(&address).await.unwrap();
        let session = cdp.attach(Site::Quark).await.unwrap().unwrap();
        assert_eq!(
            scoped_cookies(&cdp.cookies(Site::Quark, &session).await.unwrap()).unwrap()["__pus"],
            "test-cookie"
        );
        cdp.call(
            "Target.detachFromTarget",
            json!({"sessionId":session}),
            None,
        )
        .await
        .unwrap();
        let error = cdp.call("Bad.method", json!({}), None).await.unwrap_err();
        assert!(
            !serde_json::to_string(&error)
                .unwrap()
                .contains("private-cookie")
        );
        server.await.unwrap();
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_closes_dedicated_process_and_removes_profile() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let executable = home.path().join("fake-chromium");
        // A local mock executable only; no installed browser or real website is opened.
        std::fs::write(&executable,"#!/bin/sh\nfor arg; do case \"$arg\" in --user-data-dir=*) profile=${arg#*=};; esac; done\necho $$ > \"$profile/child-pid\"\nexec sleep 60\n").unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let engine = Engine::open(home.path()).unwrap();
        engine.import_site_session("quark", vec![serde_json::from_value(serde_json::json!({"name":"__pus","value":"old-cookie","domain":".quark.cn"})).unwrap()]).unwrap();
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        let directory = home.path().to_path_buf();
        let monitor = tokio::spawn(async move {
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    for entry in std::fs::read_dir(&directory).unwrap() {
                        if let Ok(pid) =
                            std::fs::read_to_string(entry.unwrap().path().join("child-pid"))
                        {
                            trigger.cancel();
                            return pid.trim().parse::<i32>().unwrap();
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap()
        });
        assert_eq!(
            engine
                .login_browser("quark", &executable, false, |_| Ok(()), cancel)
                .await
                .unwrap_err()
                .code,
            "CANCELLED"
        );
        let pid = monitor.await.unwrap();
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "browser child still alive"
        );
        assert_eq!(engine.quark_cookie().unwrap(), "__pus=old-cookie");
        assert!(!std::fs::read_dir(home.path()).unwrap().any(|e| {
            e.unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("browser-login-")
        }));
    }
}
