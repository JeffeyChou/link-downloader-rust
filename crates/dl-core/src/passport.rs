//! First-party QR sessions. Tickets, poll IDs and exchanged cookies stay in memory.
use crate::{
    Engine,
    model::Fault,
    sites::{Site, session::SessionCookie},
};
use reqwest::{
    Client, Url,
    cookie::{CookieStore, Jar},
};
use serde_json::Value;
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

fn error() -> Fault {
    Fault::new(
        "AUTH_FAILED",
        "login",
        "Unexpected provider login response; retry or use --browser",
    )
}
async fn body(req: reqwest::RequestBuilder) -> Result<Vec<u8>, Fault> {
    let mut response = req.send().await.map_err(|e| Fault::network("login", e))?;
    if !response.status().is_success() {
        return Err(error());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| Fault::network("login", e))?
    {
        if bytes.len() + chunk.len() > 1 << 20 {
            return Err(error());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
async fn json(req: reqwest::RequestBuilder) -> Result<Value, Fault> {
    let raw = body(req).await?;
    serde_json::from_slice(&raw)
        .or_else(|_| {
            let text = std::str::from_utf8(&raw)
                .unwrap_or("")
                .trim()
                .trim_end_matches(';');
            serde_json::from_str(
                text.split_once('(')
                    .and_then(|(_, v)| v.strip_suffix(')'))
                    .unwrap_or(""),
            )
        })
        .map_err(|_| error())
}
fn text(v: &Value) -> Result<&str, Fault> {
    v.as_str().filter(|s| !s.is_empty()).ok_or_else(error)
}
fn now() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .to_string()
}
pub(crate) fn decode_qrs(png: &[u8]) -> Result<Vec<String>, Fault> {
    use image::ImageDecoder;
    let decoder =
        image::codecs::png::PngDecoder::new(std::io::Cursor::new(png)).map_err(|_| error())?;
    let (w, h) = decoder.dimensions();
    if w > 2048 || h > 2048 {
        return Err(error());
    }
    let grey = image::DynamicImage::from_decoder(decoder)
        .map_err(|_| error())?
        .into_luma8();
    Ok(rqrr::PreparedImage::prepare(grey)
        .detect_grids()
        .into_iter()
        .filter_map(|g| g.decode().ok().map(|(_, s)| s))
        .collect())
}
pub struct Passport {
    site: Site,
    client: Client,
    jar: Arc<Jar>,
    gid: String,
    id: String,
    pub qr: String,
}
const BD: &str = "https://passport.baidu.com";
const BILI: &str = "https://passport.bilibili.com/x/passport-login/web/qrcode";
impl Passport {
    pub async fn start(name: &str) -> Result<Self, Fault> {
        let site = Site::named(name)?;
        let jar = Arc::new(Jar::default());
        let client = Client::builder()
            .cookie_provider(jar.clone())
            .user_agent("Mozilla/5.0 Chrome/130.0.0.0 Safari/537.36")
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(40))
            .build()
            .map_err(|e| Fault::network("login", e))?;
        let gid = uuid::Uuid::new_v4().to_string().to_uppercase();
        let (id, qr) = match site {
            Site::Baidu => {
                let v = json(client.get(format!("{BD}/v2/api/getqrcode")).query(&[
                    ("lp", "pc"),
                    ("qrloginfrom", "pc"),
                    ("gid", &gid),
                    ("apiver", "v3"),
                    ("tpl", "netdisk"),
                    ("tt", &now()),
                ]))
                .await?;
                let raw = text(&v["imgurl"])?;
                let url = if raw.starts_with("https://") {
                    Url::parse(raw)
                } else {
                    Url::parse(&format!("https://{}", raw.trim_start_matches("//")))
                }
                .map_err(|_| error())?;
                if url.host_str() != Some("passport.baidu.com")
                    || url.port().is_some()
                    || !url.username().is_empty()
                    || url.password().is_some()
                {
                    return Err(error());
                }
                let qr = decode_qrs(&body(client.get(url)).await?)?
                    .into_iter()
                    .next()
                    .ok_or_else(error)?;
                (text(&v["sign"])?.to_owned(), qr)
            }
            Site::Bilibili => {
                let v = json(
                    client
                        .get(format!("{BILI}/generate"))
                        .query(&[("source", "main-fe-header")]),
                )
                .await?;
                if v["code"] != 0 {
                    return Err(error());
                }
                (
                    text(&v["data"]["qrcode_key"])?.into(),
                    text(&v["data"]["url"])?.into(),
                )
            }
            _ => return Err(error()),
        };
        Ok(Self {
            site,
            client,
            jar,
            gid,
            id,
            qr,
        })
    }
    pub async fn poll(&self, engine: &Engine) -> Result<bool, Fault> {
        match self.site {
            Site::Bilibili => {
                let v = json(
                    self.client
                        .get(format!("{BILI}/poll"))
                        .query(&[("qrcode_key", &self.id[..]), ("source", "main-fe-header")]),
                )
                .await?;
                match (v["code"].as_i64(), v["data"]["code"].as_i64()) {
                    (Some(0), Some(86101 | 86090)) => return Ok(false),
                    (Some(0), Some(86038)) => {
                        return Err(Fault::new(
                            "QR_EXPIRED",
                            "login",
                            "Run dl login bilibili again",
                        ));
                    }
                    (Some(0), Some(0)) => {}
                    _ => return Err(error()),
                }
                let v = json(
                    self.client
                        .get("https://api.bilibili.com/x/web-interface/nav"),
                )
                .await?;
                if v["data"]["isLogin"] != true {
                    return Err(error());
                }
            }
            Site::Baidu => {
                let v = json(self.client.get(format!("{BD}/channel/unicast")).query(&[
                    ("channel_id", &self.id[..]),
                    ("gid", &self.gid),
                    ("tpl", "netdisk"),
                    ("_sdkFrom", "1"),
                    ("apiver", "v3"),
                    ("tt", &now()),
                ]))
                .await?;
                let Some(channel) = v["channel_v"].as_str().filter(|s| !s.is_empty()) else {
                    return Ok(false);
                };
                let data: Value = serde_json::from_str(channel).map_err(|_| error())?;
                match data["status"].as_i64() {
                    Some(1) => return Ok(false),
                    Some(2) => return Err(Fault::new("QR_REJECTED", "login", "Login declined")),
                    Some(0) => {}
                    _ => return Err(error()),
                }
                let home = "https://pan.baidu.com/disk/home";
                let _ = body(
                    self.client
                        .get(format!("{BD}/v3/login/main/qrbdusslogin"))
                        .query(&[
                            ("v", &now()[..]),
                            ("bduss", text(&data["v"])?),
                            ("u", home),
                            ("loginVersion", "v5"),
                            ("qrcode", "1"),
                            ("tpl", "netdisk"),
                            ("apiver", "v3"),
                            ("tt", &now()),
                            ("callback", "bd__cbs__dl"),
                        ]),
                )
                .await?;
                let mut url = Url::parse_with_params(
                    &format!("{BD}/v3/login/api/auth/"),
                    [("return_type", "5"), ("tpl", "netdisk"), ("u", home)],
                )
                .map_err(|_| error())?;
                for _ in 0..5 {
                    let response = self
                        .client
                        .get(url.clone())
                        .send()
                        .await
                        .map_err(|e| Fault::network("login", e))?;
                    if !response.status().is_redirection() {
                        break;
                    }
                    url = url
                        .join(
                            response
                                .headers()
                                .get("location")
                                .and_then(|v| v.to_str().ok())
                                .ok_or_else(error)?,
                        )
                        .map_err(|_| error())?;
                    if url.scheme() != "https"
                        || !matches!(url.host_str(), Some("passport.baidu.com" | "pan.baidu.com"))
                        || url.port().is_some()
                        || !url.username().is_empty()
                        || url.password().is_some()
                    {
                        return Err(error());
                    }
                }
                let v=json(self.client.get("https://pan.baidu.com/api/loginStatus?clienttype=0&app_id=250528&web=1&channel=chunlei")).await?;
                if v["errno"] != 0 || text(&v["login_info"]["bdstoken"]).is_err() {
                    return Err(error());
                }
            }
            _ => return Err(error()),
        }
        // Project the jar onto the exact hosts each downloader needs. Never broaden origin scope.
        let hosts: &[&str] = if self.site == Site::Bilibili {
            &["api.bilibili.com", "www.bilibili.com"]
        } else {
            &["pan.baidu.com"]
        };
        let mut cookies = Vec::new();
        for host in hosts.iter().filter(|h| self.site.cookie_domain(h)) {
            let url = Url::parse(&format!("https://{host}/")).unwrap();
            if let Some(header) = self.jar.cookies(&url) {
                for pair in header.to_str().map_err(|_| error())?.split("; ") {
                    let (name, value) = pair.split_once('=').ok_or_else(error)?;
                    cookies.push(SessionCookie {
                        name: name.into(),
                        value: value.into(),
                        domain: host.to_string(),
                        path: "/".into(),
                        secure: true,
                        http_only: true,
                        expires: None,
                    });
                }
            }
        }
        let required = if self.site == Site::Bilibili {
            "SESSDATA"
        } else {
            "BDUSS"
        };
        if !cookies
            .iter()
            .any(|c| c.name == required && !c.value.is_empty())
        {
            return Err(error());
        }
        engine.import_site_session(self.site.key(), cookies)?;
        Ok(true)
    }
}
