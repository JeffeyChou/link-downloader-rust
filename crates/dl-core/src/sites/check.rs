//! Read-only identity checks against fixed first-party endpoints. The
//! response schema contains only the authentication verdict and membership.
use super::{DESKTOP_UA, Site, bounded};
use crate::{Engine, model::Fault};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

fn login() -> Fault {
    Fault::new(
        "AUTH_REQUIRED",
        "account",
        "Session is missing or expired. Sign in to the selected service.",
    )
}
impl Engine {
    pub async fn check_account(
        &self,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, Fault> {
        let site = Site::named(name)?;
        if site == Site::Quark {
            return self.check_quark_account(cancel).await;
        }
        let mut status = self.site_session_status(name)?;
        let url = match site {
            Site::Bilibili => "https://api.bilibili.com/x/web-interface/nav",
            Site::Baidu => {
                "https://pan.baidu.com/api/loginStatus?clienttype=0&app_id=250528&web=1&channel=chunlei"
            }
            Site::Pan123 => "https://www.123pan.cn/b/api/user/info",
            Site::Wechat => "https://yuanbao.tencent.com/api/getuserinfo",
            Site::Instagram => "https://www.instagram.com/api/v1/accounts/current_user/?edit=true",
            _ => {
                return Err(Fault::new(
                    "NOT_IMPLEMENTED",
                    "account",
                    "This provider only exposes local session status",
                ));
            }
        };
        let client = reqwest::Client::builder()
            .cookie_provider(self.site_jar(site)?)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(15))
            .user_agent(DESKTOP_UA)
            .build()
            .map_err(|e| Fault::network("account", e))?;
        let fetch = async |url: &str| {
            let mut req = client.get(url).header("Referer", site.login_url());
            if site == Site::Pan123 {
                let token = self
                    .store
                    .optional_document::<String>(crate::pan::pan123::ACCOUNT)?
                    .filter(|s| !s.is_empty())
                    .ok_or_else(login)?;
                req = req
                    .bearer_auth(token)
                    .header("platform", "web")
                    .header("App-Version", "3");
            } else if status["unexpired_cookies"].as_u64().unwrap_or(0) == 0 {
                return Err(login());
            }
            if site == Site::Instagram {
                req = req.header("X-IG-App-ID", "936619743392459")
            }
            let response = tokio::select! {_=cancel.cancelled()=>return Err(Fault::cancelled()),r=req.send()=>r.map_err(|e|Fault::network("account",e))?};
            if response.status().is_redirection() || response.status().as_u16() == 401 {
                return Err(login());
            }
            if !response.status().is_success() {
                return Err(crate::http::status_error("account", response.status()));
            }
            let bytes = bounded(response, 1 << 20, cancel).await?;
            serde_json::from_slice::<Value>(&bytes)
                .map_err(|_| Fault::new("SITE_CHANGED", "account", "Unexpected account response"))
        };
        let v = fetch(url).await?;
        let member = match site {
            Site::Bilibili if v["data"]["isLogin"] == true => match (
                v["data"]["vipStatus"].as_u64(),
                v["data"]["vipType"].as_u64(),
            ) {
                (Some(1), Some(2)) => Some("YEAR_VIP"),
                (Some(1), _) => Some("VIP"),
                (Some(0), _) => Some("NORMAL"),
                _ => None,
            },
            Site::Baidu
                if v["errno"] == 0
                    && v["login_info"]["bdstoken"]
                        .as_str()
                        .is_some_and(|s| !s.is_empty()) =>
            {
                let m=fetch("https://pan.baidu.com/rest/2.0/membership/user?clienttype=0&app_id=250528&web=1&channel=chunlei&method=query").await?;
                match m["current_product"]["detail_cluster"].as_str() {
                    Some("svip") => Some("SVIP"),
                    Some("vip") => Some("VIP"),
                    Some("") => Some("NORMAL"),
                    _ => None,
                }
            }
            Site::Pan123 if v["code"] == 0 && v["data"].is_object() => v["data"]["Vip"]
                .as_bool()
                .or_else(|| v["data"]["vip"].as_bool())
                .map(|yes| if yes { "VIP" } else { "NORMAL" }),
            Site::Wechat
                if v.is_object()
                    && v.get("error").is_none()
                    && v.get("code").is_none_or(|v| v == 0) =>
            {
                None
            }
            Site::Instagram if v["user"]["pk"].is_number() || v["user"]["pk"].is_string() => None,
            _ => return Err(login()),
        };
        status["authentication"] = json!("verified");
        status["member_type"] = json!(member);
        Ok(status)
    }
}
