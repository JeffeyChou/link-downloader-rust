use super::{Site, site_fault};
use crate::{Engine, model::Fault};
use reqwest::{
    Url,
    cookie::{CookieStore, Jar},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

/// A deliberately small cookie import format. Export only the selected site's
/// cookies from an explicitly authorized browser, never an entire browser profile.
#[derive(Clone, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SessionCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    #[serde(default = "root_path")]
    pub path: String,
    #[serde(default = "secure")]
    pub secure: bool,
    /// Unix seconds; omitted or <=0 denotes a browser-session cookie.
    #[serde(default)]
    pub expires: Option<f64>,
    #[serde(default, rename = "httpOnly", alias = "http_only")]
    pub http_only: bool,
}
fn root_path() -> String {
    "/".into()
}
fn secure() -> bool {
    true
}
fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}
fn alive(cookie: &SessionCookie) -> bool {
    cookie.expires.is_none_or(|e| e <= 0. || e > now())
}
fn key(site: Site) -> String {
    format!("site-session:{}", site.key())
}

impl Engine {
    pub fn import_site_session(
        &self,
        site: &str,
        cookies: Vec<SessionCookie>,
    ) -> Result<Value, Fault> {
        let site = Site::named(site)?;
        if cookies.is_empty() || cookies.len() > 200 {
            return Err(site_fault(
                "INVALID_ARGUMENT",
                site,
                "Import 1..200 site-scoped cookies",
            ));
        }
        for cookie in &cookies {
            validate(site, cookie)?;
        }
        // One atomic replacement in the existing private database. No raw-cookie
        // response, browser-file migration, or silent merge across accounts.
        self.store.put_document(&key(site), &cookies)?;
        self.site_session_status(site.key())
    }
    pub fn site_session_status(&self, site: &str) -> Result<Value, Fault> {
        let site = Site::named(site)?;
        let cookies = self
            .store
            .optional_document::<Vec<SessionCookie>>(&key(site))?
            .unwrap_or_default();
        Ok(json!({"site":site.key(), "stored_cookies":cookies.len(),
            "unexpired_cookies":cookies.iter().filter(|c| alive(c)).count(),
            "authentication":"not_checked", "login_url":site.login_url(),
            "instructions":"Open login_url in an explicitly authorized browser, scan the site's login QR if offered, then import only this site's cookies through account.import. No browser or worker starts automatically."}))
    }
    pub fn clear_site_session(&self, site: &str) -> Result<Value, Fault> {
        let site = Site::named(site)?;
        self.store
            .put_document(&key(site), &Vec::<SessionCookie>::new())?;
        // Logical removal only; SQLite/WAL is not secure erasure and remote logout
        // is not performed. Existing signed download recipes remain unchanged.
        self.site_session_status(site.key())
    }
    pub(super) fn site_jar(&self, site: Site) -> Result<Arc<Jar>, Fault> {
        let jar = Arc::new(Jar::default());
        for cookie in self
            .store
            .optional_document::<Vec<SessionCookie>>(&key(site))?
            .unwrap_or_default()
        {
            validate(site, &cookie)?;
            if !alive(&cookie) {
                continue;
            }
            let host = cookie.domain.trim_start_matches('.');
            let url = Url::parse(&format!("https://{host}/"))
                .map_err(|_| site_fault("INVALID_ARGUMENT", site, "Invalid cookie domain"))?;
            let mut text = format!("{}={}; Path={}", cookie.name, cookie.value, cookie.path);
            if cookie.domain.starts_with('.') {
                text.push_str(&format!("; Domain={host}"));
            }
            if cookie.secure {
                text.push_str("; Secure");
            }
            if cookie.http_only {
                text.push_str("; HttpOnly");
            }
            if let Some(expiry) = cookie.expires.filter(|e| *e > 0.) {
                text.push_str(&format!(
                    "; Max-Age={}",
                    (expiry - now()).max(0.).floor() as u64
                ));
            }
            jar.add_cookie_str(&text, &url);
        }
        Ok(jar)
    }
}
fn validate(site: Site, c: &SessionCookie) -> Result<(), Fault> {
    let domain = c.domain.trim_start_matches('.');
    let valid_name = !c.name.is_empty()
        && c.name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
    let valid_value = c
        .value
        .bytes()
        // Browsers can export printable JSON/quoted cookie values. Semicolons
        // and controls, not quotes or commas, can break this Set-Cookie boundary.
        .all(|b| (0x20..0x7f).contains(&b) && b != b';');
    let valid_domain = domain.len() <= 253
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
    if !site.cookie_domain(domain)
        || !valid_domain
        || c.domain.starts_with("..")
        || !valid_name
        || !valid_value
        || c.name.len() > 256
        || c.value.len() > 16384
        || !c.path.starts_with('/')
        || c.path.len() > 2048
        || c.path.bytes().any(|b| b <= 0x20 || b >= 0x7f || b == b';')
        || c.expires
            .is_some_and(|e| !e.is_finite() || e > 253402300799.)
    {
        return Err(site_fault(
            "COOKIE_SCOPE",
            site,
            "Invalid cookie or cookie outside the selected site's domain boundary; values are never echoed",
        ));
    }
    Ok(())
}

pub(super) fn has_cookie(jar: &Jar, url: &Url) -> bool {
    jar.cookies(url).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn browser_cookie_values_round_trip_without_attribute_injection() {
        let temp = tempfile::tempdir().unwrap();
        let engine = Engine::open(temp.path()).unwrap();
        for value in [
            r#"{"items": ["x", "y"]}"#,
            r#""quoted""#,
            r"back\slash",
            "a,b",
        ] {
            let cookie = SessionCookie {
                name: "fixture".into(),
                value: value.into(),
                domain: "yuanbao.tencent.com".into(),
                path: "/".into(),
                secure: true,
                expires: None,
                http_only: true,
            };
            engine.import_site_session("wechat", vec![cookie]).unwrap();
            let jar = engine.site_jar(Site::Wechat).unwrap();
            assert_eq!(
                jar.cookies(&Url::parse("https://yuanbao.tencent.com/api/getuserinfo").unwrap())
                    .unwrap()
                    .to_str()
                    .unwrap(),
                format!("fixture={value}")
            );
            assert!(!has_cookie(
                &jar,
                &Url::parse("https://channels.weixin.qq.com/").unwrap()
            ));
        }
        for value in ["value; Domain=evil.test", "value\r\nHeader: bad"] {
            let cookie = SessionCookie {
                name: "fixture".into(),
                value: value.into(),
                domain: "yuanbao.tencent.com".into(),
                path: "/".into(),
                secure: true,
                expires: None,
                http_only: true,
            };
            assert!(engine.import_site_session("wechat", vec![cookie]).is_err());
        }
    }
    #[test]
    fn scope_path_expiry_and_redaction() {
        let temp = tempfile::tempdir().unwrap();
        let engine = Engine::open(temp.path()).unwrap();
        let mut c = SessionCookie {
            name: "session".into(),
            value: "PRIVATE_TEST_MARKER".into(),
            domain: ".xiaohongshu.com".into(),
            path: "/explore".into(),
            secure: true,
            expires: None,
            http_only: true,
        };
        let status = engine
            .import_site_session("xiaohongshu", vec![c.clone()])
            .unwrap();
        assert!(!status.to_string().contains("PRIVATE_TEST_MARKER"));
        let jar = engine.site_jar(Site::Xiaohongshu).unwrap();
        assert!(has_cookie(
            &jar,
            &Url::parse("https://www.xiaohongshu.com/explore/a").unwrap()
        ));
        for url in [
            "https://www.xiaohongshu.com/other",
            "http://www.xiaohongshu.com/explore/a",
            "https://evil.test/explore/a",
        ] {
            assert!(!has_cookie(&jar, &Url::parse(url).unwrap()));
        }
        c.domain = ".com".into();
        assert_eq!(
            engine
                .import_site_session("xiaohongshu", vec![c.clone()])
                .unwrap_err()
                .code,
            "COOKIE_SCOPE"
        );
        c.domain = "xiaohongshu.com.evil.test".into();
        assert!(
            engine
                .import_site_session("xiaohongshu", vec![c.clone()])
                .is_err()
        );
        for domain in [
            "user@www.xiaohongshu.com",
            "www.\r\nxiaohongshu.com",
            ".bad; Domain=.xiaohongshu.com",
        ] {
            c.domain = domain.into();
            assert!(
                engine
                    .import_site_session("xiaohongshu", vec![c.clone()])
                    .is_err()
            );
        }
        c.domain = ".xiaohongshu.com".into();
        c.expires = Some(1.);
        engine.import_site_session("xiaohongshu", vec![c]).unwrap();
        assert!(!has_cookie(
            &engine.site_jar(Site::Xiaohongshu).unwrap(),
            &Url::parse("https://www.xiaohongshu.com/explore/a").unwrap()
        ));
        assert_eq!(
            engine.clear_site_session("xiaohongshu").unwrap()["stored_cookies"],
            0
        );
    }
}
