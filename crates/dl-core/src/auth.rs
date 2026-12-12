//! Shared credential validation and terminal QR protocol. Browser fallback lives in browser.rs.
use crate::{
    Engine,
    model::Fault,
    sites::{Site, session::SessionCookie},
};
use futures_util::StreamExt;
use reqwest::{Client, Url};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

pub struct LoginSession {
    pub qr_url: String,
    request_id: String,
    token: String,
    created: Instant,
    client: Client,
    uop: String,
    pan: String,
    drive: String,
}
fn auth_error(message: &str) -> Fault {
    Fault::new("AUTH_FAILED", "login", message)
}
async fn get(
    client: &Client,
    url: Url,
    cookie: &str,
    cancel: &CancellationToken,
) -> Result<(Value, BTreeMap<String, String>), Fault> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Fault::cancelled()),
        result = async {
            let response = client.get(url).header("Referer", "https://pan.quark.cn/").header("Cookie", cookie)
                .send().await.map_err(|e| Fault::network("login", e))?;
            if !response.status().is_success() { return Err(auth_error("Login service returned an HTTP error")); }
            let mut cookies = BTreeMap::new();
            for header in response.headers().get_all("set-cookie") {
                if let Ok(header) = header.to_str()
                    && let Some((key,value)) = header.split(';').next().and_then(|s| s.split_once('='))
                    && matches!(key, "__pus" | "__puus" | "__kp" | "__kps" | "__ktd") && !value.is_empty() {
                    cookies.insert(key.to_owned(),value.to_owned());
                }
            }
            let mut body = Vec::new();
            let mut stream = response.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|e| Fault::network("login",e))?;
                if body.len() + chunk.len() > 1024 * 1024 { return Err(auth_error("Login response too large")); }
                body.extend_from_slice(&chunk);
            }
            Ok((serde_json::from_slice(&body).map_err(|_| auth_error("Invalid login response"))?,cookies))
        } => result
    }
}
fn endpoint(base: &str, path: &str, query: &[(&str, &str)]) -> Url {
    let mut url = Url::parse(&format!("{base}{path}")).expect("constant endpoint");
    url.query_pairs_mut().extend_pairs(query.iter().copied());
    url
}
fn cookies(map: &BTreeMap<String, String>) -> String {
    map.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}
impl LoginSession {
    pub async fn start(cancel: &CancellationToken) -> Result<Self, Fault> {
        Self::start_at(
            "https://uop.quark.cn",
            "https://pan.quark.cn",
            "https://drive-pc.quark.cn/1/clouddrive",
            cancel,
        )
        .await
    }
    async fn start_at(
        uop: &str,
        pan: &str,
        drive: &str,
        cancel: &CancellationToken,
    ) -> Result<Self, Fault> {
        let client = Client::builder()
            .user_agent("Mozilla/5.0 Chrome/130.0.0.0 Safari/537.36")
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| Fault::network("login", e))?;
        let request_id = uuid::Uuid::new_v4().to_string();
        let url = endpoint(
            uop,
            "/cas/ajax/getTokenForQrcodeLogin",
            &[
                ("client_id", "532"),
                ("v", "1.2"),
                ("request_id", &request_id),
            ],
        );
        let (v, _) = get(&client, url, "", cancel).await?;
        if v["status"].as_i64() != Some(2000000) {
            return Err(auth_error("Could not create QR login session"));
        }
        let token = v["data"]["members"]["token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| auth_error("Missing QR token"))?
            .to_owned();
        let qr_url = endpoint(
            "https://su.quark.cn",
            "/4_eMHBJ",
            &[
                ("token", &token),
                ("client_id", "532"),
                ("ssb", "weblogin"),
                ("uc_param_str", ""),
                (
                    "uc_biz_str",
                    "S:custom|OPT:SAREA@0|OPT:IMMERSIVE@1|OPT:BACK_BTN_STYLE@0",
                ),
            ],
        )
        .to_string();
        Ok(Self {
            qr_url,
            request_id,
            token,
            created: Instant::now(),
            client,
            uop: uop.into(),
            pan: pan.into(),
            drive: drive.into(),
        })
    }
    /// Returns true only after cookie exchange, account validation and durable storage.
    pub async fn poll(&self, engine: &Engine, cancel: &CancellationToken) -> Result<bool, Fault> {
        if self.created.elapsed() >= Duration::from_secs(300) {
            return Err(Fault::new(
                "QR_EXPIRED",
                "login",
                "QR expired; run login again",
            ));
        }
        let url = endpoint(
            &self.uop,
            "/cas/ajax/getServiceTicketByQrcodeToken",
            &[
                ("client_id", "532"),
                ("v", "1.2"),
                ("request_id", &self.request_id),
                ("token", &self.token),
            ],
        );
        let (v, _) = get(&self.client, url, "", cancel).await?;
        match v["status"].as_i64() {
            Some(50004001) => return Ok(false),
            Some(50004002) => {
                return Err(Fault::new(
                    "QR_EXPIRED",
                    "login",
                    "QR expired; run login again",
                ));
            }
            Some(2000000) => {}
            _ => return Err(auth_error("QR login was rejected")),
        }
        let ticket = v["data"]["members"]["service_ticket"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| auth_error("Missing login ticket"))?;
        let (v, jar) = get(
            &self.client,
            endpoint(
                &self.pan,
                "/account/info",
                &[("st", ticket), ("lw", "scan")],
            ),
            "",
            cancel,
        )
        .await?;
        if v["success"].as_bool() != Some(true) || !jar.contains_key("__pus") {
            return Err(auth_error("Cookie exchange failed"));
        }
        validate_and_store(engine, &self.client, jar, &self.pan, &self.drive, cancel).await?;
        Ok(true)
    }
}
pub(crate) async fn validate_and_store(
    engine: &Engine,
    client: &Client,
    mut jar: BTreeMap<String, String>,
    pan: &str,
    drive: &str,
    cancel: &CancellationToken,
) -> Result<(), Fault> {
    if !jar.get("__pus").is_some_and(|v| !v.is_empty())
        || jar.iter().any(|(key, value)| {
            !matches!(
                key.as_str(),
                "__pus" | "__puus" | "__kp" | "__kps" | "__ktd"
            ) || value.contains(';')
                || reqwest::header::HeaderValue::from_str(value).is_err()
        })
    {
        return Err(auth_error("Invalid Quark login cookies"));
    }
    let (v, _) = get(
        client,
        endpoint(pan, "/account/info", &[("fr", "pc"), ("platform", "pc")]),
        &cookies(&jar),
        cancel,
    )
    .await?;
    if v["success"].as_bool() != Some(true) {
        return Err(auth_error("Account validation failed"));
    }
    // Use a provider account ID only when it is supplied; a nickname is not
    // an identity. Otherwise bindings are pinned to the __pus generation.
    let subject = v["data"]["user_id"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 128)
        .map(str::to_owned);
    let (v, fresh) = get(
        client,
        endpoint(
            drive,
            "/member",
            &[("pr", "ucpro"), ("fr", "pc"), ("fetch_identity", "true")],
        ),
        &cookies(&jar),
        cancel,
    )
    .await?;
    if v["code"].as_i64() != Some(0) {
        return Err(auth_error("Drive login validation failed"));
    }
    jar.extend(fresh);
    if cancel.is_cancelled() {
        return Err(Fault::cancelled());
    }
    let member = v["data"]["member_type"].as_str().filter(|s| {
        matches!(
            *s,
            "NORMAL" | "SUPER_VIP" | "EXP_SVIP" | "VIP" | "EXP_VIP" | "Z_VIP"
        )
    });
    let previous = if matches!(
        engine.quark_selector,
        crate::store::quark_accounts::Selector::Id(_)
    ) {
        engine
            .selected_quark()?
            .map(|a| a.cookies)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let cookies: Vec<_> = jar
        .into_iter()
        .map(|(name, value)| {
            let expires = previous
                .iter()
                .find(|c| c.name == name)
                .and_then(|c| c.expires);
            SessionCookie {
                name,
                value,
                domain: ".quark.cn".into(),
                path: "/".into(),
                secure: true,
                expires,
                http_only: true,
            }
        })
        .collect();
    for c in &cookies {
        crate::sites::session::validate(Site::Quark, c)?;
    }
    engine.save_quark_session(&cookies, member, subject.as_deref())?;
    Ok(())
}
impl Engine {
    pub async fn check_quark_account(
        &self,
        cancel: &CancellationToken,
    ) -> Result<serde_json::Value, Fault> {
        let profile = self.selected_quark()?.ok_or_else(|| {
            Fault::new(
                "AUTH_REQUIRED",
                "account",
                "Run dl login quark to add an account",
            )
        })?;
        let pinned = self.pinned_quark(&profile.id);
        let cookie = pinned.quark_cookie()?;
        let jar = cookie
            .split("; ")
            .filter_map(|p| p.split_once('='))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .user_agent("Mozilla/5.0 Chrome/130.0.0.0 Safari/537.36")
            .build()
            .map_err(|e| Fault::network("account", e))?;
        validate_and_store(
            &pinned,
            &client,
            jar,
            "https://pan.quark.cn",
            "https://drive-pc.quark.cn/1/clouddrive",
            cancel,
        )
        .await?;
        let mut status = pinned.site_session_status("quark")?;
        status["authentication"] = serde_json::json!("verified");
        Ok(status)
    }
    pub(crate) fn quark_cookie(&self) -> Result<String, Fault> {
        use reqwest::cookie::CookieStore;
        let jar = self.site_jar(Site::Quark)?;
        let url = Url::parse("https://drive-pc.quark.cn/1/clouddrive/member").unwrap();
        Ok(jar
            .cookies(&url)
            .and_then(|v| v.to_str().ok().map(str::to_owned))
            .unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    #[tokio::test]
    async fn qr_wait_exchange_validate_and_persist_without_browser() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let steps = vec![
                (
                    "getTokenForQrcodeLogin",
                    json!({"status":2000000,"data":{"members":{"token":"test-qr-token"}}}),
                    "",
                ),
                (
                    "getServiceTicketByQrcodeToken",
                    json!({"status":50004001}),
                    "",
                ),
                (
                    "getServiceTicketByQrcodeToken",
                    json!({"status":2000000,"data":{"members":{"service_ticket":"private-ticket"}}}),
                    "",
                ),
                (
                    "/account/info?st=private-ticket",
                    json!({"success":true}),
                    "Set-Cookie: __pus=private-cookie; HttpOnly; Path=/\r\n",
                ),
                (
                    "/account/info?fr=pc",
                    json!({"success":true,"data":{"nickname":"test"}}),
                    "",
                ),
                (
                    "/member?",
                    json!({"code":0}),
                    "Set-Cookie: __puus=rotated-cookie; Path=/\r\n",
                ),
            ];
            for (path, body, cookies) in steps {
                let (mut socket, _) =
                    tokio::time::timeout(Duration::from_secs(3), listener.accept())
                        .await
                        .unwrap()
                        .unwrap();
                let mut bytes = Vec::new();
                let mut buf = [0; 4096];
                while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = socket.read(&mut buf).await.unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&buf[..n]);
                }
                let request = String::from_utf8(bytes).unwrap();
                assert!(request.contains(path));
                if path == "/account/info?fr=pc" {
                    assert!(request.contains("__pus=private-cookie"));
                }
                let body = body.to_string();
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{cookies}Connection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
            }
        });
        let home = tempfile::tempdir().unwrap();
        let engine = Engine::open(home.path()).unwrap();
        let cancel = CancellationToken::new();
        let mut session = LoginSession::start_at(&base, &base, &base, &cancel)
            .await
            .unwrap();
        assert!(session.qr_url.starts_with("https://su.quark.cn/4_eMHBJ?"));
        assert!(!session.poll(&engine, &cancel).await.unwrap());
        assert!(engine.quark_cookie().unwrap().is_empty());
        assert!(session.poll(&engine, &cancel).await.unwrap());
        server.await.unwrap();
        drop(engine);
        let reopened = Engine::open(home.path()).unwrap();
        assert!(!reopened.quark_cookie().unwrap().is_empty());
        let cookie = reopened.quark_cookie().unwrap();
        assert!(
            cookie.contains("__pus=private-cookie") && cookie.contains("__puus=rotated-cookie")
        );
        session.created = Instant::now() - Duration::from_secs(301);
        assert_eq!(
            session.poll(&reopened, &cancel).await.unwrap_err().code,
            "QR_EXPIRED"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(home.path().join("state.sqlite3"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }
    #[tokio::test]
    async fn rejected_browser_cookie_keeps_existing_login() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            let mut buf = [0; 4096];
            while !bytes.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = socket.read(&mut buf).await.unwrap();
                assert!(n > 0);
                bytes.extend_from_slice(&buf[..n]);
            }
            let body = r#"{"success":false,"message":"secret-cookie"}"#;
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        });
        let home = tempfile::tempdir().unwrap();
        let engine = Engine::open(home.path()).unwrap();
        engine.import_site_session("quark", vec![serde_json::from_value(serde_json::json!({"name":"__pus","value":"old-cookie","domain":".quark.cn"})).unwrap()]).unwrap();
        let jar = BTreeMap::from([("__pus".into(), "secret-cookie".into())]);
        let error = validate_and_store(
            &engine,
            &Client::new(),
            jar,
            &base,
            &base,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "AUTH_FAILED");
        assert!(
            !serde_json::to_string(&error)
                .unwrap()
                .contains("secret-cookie")
        );
        assert_eq!(engine.quark_cookie().unwrap(), "__pus=old-cookie");
        server.await.unwrap();
    }
    #[tokio::test]
    async fn cancelled_login_has_no_credentials() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let error = LoginSession::start_at(
            "http://127.0.0.1:1",
            "http://127.0.0.1:1",
            "http://127.0.0.1:1",
            &cancel,
        )
        .await
        .err()
        .unwrap();
        assert_eq!(error.code, "CANCELLED");
    }
}
