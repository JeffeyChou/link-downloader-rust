//! Native site metadata resolvers. Credentials are used only by bounded,
//! provider-scoped metadata clients; media byte transfer remains in the core.
mod check;
mod douyin;
mod json_page;
mod mp4;
pub mod session;
mod social;
mod telegram;
mod wechat;
mod xiaohongshu;

use crate::{
    Engine, http, media,
    model::{Fault, Probe, Source},
};
use futures_util::StreamExt;
use reqwest::{Url, cookie::Jar};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

const PAGE_LIMIT: usize = 8 << 20;
const MOBILE_UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 16_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/16.6 Mobile/15E148 Safari/604.1";
const DESKTOP_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Site {
    Quark,
    X,
    Instagram,
    Youtube,
    Baidu,
    Bilibili,
    Pan123,
    Douyin,
    Xiaohongshu,
    Wechat,
    /// Public posts only; never has an account/session.
    Telegram,
}
impl Site {
    pub fn named(name: &str) -> Result<Self, Fault> {
        match name {
            "instagram" => Ok(Self::Instagram),
            "x" => Ok(Self::X),
            "youtube" => Ok(Self::Youtube),
            "bilibili" => Ok(Self::Bilibili),
            "123" | "123pan" => Ok(Self::Pan123),
            "yuanbao" => Ok(Self::Wechat),
            "baidu" => Ok(Self::Baidu),
            "quark" => Ok(Self::Quark),
            "douyin" => Ok(Self::Douyin),
            "xiaohongshu" => Ok(Self::Xiaohongshu),
            "wechat" => Ok(Self::Wechat),
            _ => Err(Fault::new(
                "INVALID_ARGUMENT",
                "account",
                "Unknown login site. Choose quark, baidu, 123, bilibili, douyin, xiaohongshu, wechat, instagram, x or youtube",
            )),
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Self::X => "x",
            Self::Instagram => "instagram",
            Self::Youtube => "youtube",
            Self::Bilibili => "bilibili",
            Self::Pan123 => "123",
            Self::Baidu => "baidu",
            Self::Quark => "quark",
            Self::Douyin => "douyin",
            Self::Xiaohongshu => "xiaohongshu",
            Self::Wechat => "wechat",
            Self::Telegram => "telegram",
        }
    }
    pub fn login_url(self) -> &'static str {
        match self {
            Self::X => "https://x.com/",
            Self::Instagram => "https://www.instagram.com/",
            Self::Youtube => "https://www.youtube.com/",
            Self::Bilibili => "https://www.bilibili.com/",
            Self::Pan123 => "https://www.123pan.com/",
            Self::Baidu => "https://pan.baidu.com/disk/main",
            Self::Quark => "https://pan.quark.cn/",
            Self::Douyin => "https://www.douyin.com/",
            Self::Xiaohongshu => "https://www.xiaohongshu.com/explore",
            Self::Wechat => "https://yuanbao.tencent.com/",
            Self::Telegram => "https://t.me/",
        }
    }
    pub(crate) fn cookie_domain(self, host: &str) -> bool {
        match self {
            Self::X => within(host, "x.com") || within(host, "twitter.com"),
            Self::Instagram => within(host, "instagram.com"),
            Self::Youtube => within(host, "youtube.com"),
            Self::Bilibili => within(host, "bilibili.com"),
            Self::Pan123 => false,
            Self::Baidu => host == "baidu.com" || host == "pan.baidu.com",
            Self::Quark => {
                host == "quark.cn" || host == "drive-pc.quark.cn" || host == "pan.quark.cn"
            }
            Self::Douyin => within(host, "douyin.com") || within(host, "iesdouyin.com"),
            Self::Xiaohongshu => within(host, "xiaohongshu.com") || within(host, "rednote.com"),
            Self::Wechat => within(host, "yuanbao.tencent.com") || host == "channels.weixin.qq.com",
            Self::Telegram => false,
        }
    }
    fn metadata_host(self, host: &str) -> bool {
        match self {
            Self::X => matches!(
                host,
                "x.com"
                    | "www.x.com"
                    | "twitter.com"
                    | "www.twitter.com"
                    | "cdn.syndication.twimg.com"
            ),
            Self::Instagram => matches!(host, "instagram.com" | "www.instagram.com"),
            Self::Youtube => false,
            Self::Bilibili | Self::Pan123 => false,
            Self::Baidu => host == "pan.baidu.com",
            Self::Quark => host == "pan.quark.cn",
            Self::Douyin => matches!(
                host,
                "v.douyin.com"
                    | "douyin.com"
                    | "www.douyin.com"
                    | "m.douyin.com"
                    | "iesdouyin.com"
                    | "www.iesdouyin.com"
                    | "m.iesdouyin.com"
            ),
            Self::Xiaohongshu => matches!(
                host,
                "xhslink.com"
                    | "www.xhslink.com"
                    | "xiaohongshu.com"
                    | "www.xiaohongshu.com"
                    | "rednote.com"
                    | "www.rednote.com"
            ),
            Self::Wechat => matches!(
                host,
                "weixin.qq.com" | "channels.weixin.qq.com" | "yuanbao.tencent.com"
            ),
            Self::Telegram => matches!(host, "t.me" | "telegram.me" | "www.telegram.me"),
        }
    }
}
fn within(host: &str, parent: &str) -> bool {
    host == parent
        || host
            .strip_suffix(parent)
            .is_some_and(|prefix| prefix.ends_with('.'))
}
fn safe_url(text: &str) -> Result<Url, Fault> {
    let url = Url::parse(text)
        .map_err(|_| Fault::new("INVALID_URL", "site", "Expected an absolute HTTP(S) URL"))?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str().is_none()
        || text.chars().any(char::is_control)
    {
        return Err(Fault::new(
            "INVALID_URL",
            "site",
            "Unsupported URL or embedded credentials",
        ));
    }
    Ok(url)
}
pub(crate) fn input_url(text: &str) -> Result<Url, Fault> {
    if !text.trim().contains(char::is_whitespace)
        && let Ok(url) = safe_url(text.trim())
    {
        return Ok(url);
    }
    let mut positions = text
        .match_indices("https://")
        .chain(text.match_indices("http://"));
    let first = positions.next().map(|(i, _)| i);
    if text.len() > 32768 || positions.next().is_some() {
        return Err(Fault::new(
            "INVALID_URL",
            "site",
            "Share text must contain exactly one URL",
        ));
    }
    let start = first.ok_or_else(|| {
        Fault::new(
            "INVALID_URL",
            "site",
            "Expected a URL or a single site share link",
        )
    })?;
    let candidate = text[start..]
        .split(|c: char| c.is_whitespace() || "<>\"'《》【】（）".contains(c))
        .next()
        .unwrap_or("")
        .trim_end_matches(['。', '，', '！', '；', ')', ',', '.']);
    let url = safe_url(candidate)?;
    if !crate::pan::is_cloud_host(url.host_str().unwrap_or(""))
        && ![
            Site::X,
            Site::Instagram,
            Site::Quark,
            Site::Douyin,
            Site::Xiaohongshu,
            Site::Wechat,
            Site::Telegram,
        ]
        .iter()
        .any(|s| s.metadata_host(url.host_str().unwrap_or("")))
    {
        return Err(Fault::new(
            "INVALID_URL",
            "site",
            "Share-text extraction supports only the dedicated sites",
        ));
    }
    Ok(url)
}
pub(crate) fn classify(text: &str) -> Result<Option<Site>, Fault> {
    let url = input_url(text)?;
    let host = url.host_str().unwrap_or("");
    Ok([
        Site::X,
        Site::Instagram,
        Site::Quark,
        Site::Douyin,
        Site::Xiaohongshu,
        Site::Wechat,
        Site::Telegram,
    ]
    .into_iter()
    .find(|s| s.metadata_host(host)))
}
pub fn login_site(raw: &str) -> Option<&'static str> {
    let url = input_url(raw).ok()?;
    match url.host_str()? {
        "space.bilibili.com" | "b23.tv" | "www.bilibili.com" | "bilibili.com"
        | "m.bilibili.com" => Some("bilibili"),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "youtu.be" => Some("youtube"),
        _ => classify(raw)
            .ok()
            .flatten()
            .filter(|s| *s != Site::Telegram)
            .map(Site::key),
    }
}
fn site_fault(code: &str, site: Site, message: &str) -> Fault {
    let mut error = Fault::new(code, "site", &format!("{}: {message}", site.key()));
    error.docs_refs.push("docs/sites.md".into());
    error
}
struct MetadataClient {
    site: Site,
    client: reqwest::Client,
    jar: Arc<Jar>,
}
impl MetadataClient {
    fn new(site: Site, jar: Arc<Jar>) -> Result<Self, Fault> {
        let client = reqwest::Client::builder()
            .cookie_provider(jar.clone())
            .referer(false)
            .user_agent(if site == Site::Douyin {
                MOBILE_UA
            } else {
                DESKTOP_UA
            })
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::custom(move |attempt| {
                let u = attempt.url();
                if attempt.previous().len() >= 8
                    || u.scheme() != "https"
                    || u.port().is_some_and(|p| p != 443)
                    || !u.username().is_empty()
                    || u.password().is_some()
                    || !site.metadata_host(u.host_str().unwrap_or(""))
                {
                    attempt.error("Site metadata redirect left its credential boundary")
                } else {
                    attempt.follow()
                }
            }))
            .build()
            .map_err(|e| Fault::network("site", e))?;
        Ok(Self { site, client, jar })
    }
    fn request(
        &self,
        method: reqwest::Method,
        url: &Url,
    ) -> Result<reqwest::RequestBuilder, Fault> {
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some_and(|p| p != 443)
            || !self.site.metadata_host(url.host_str().unwrap_or(""))
        {
            return Err(site_fault(
                "COOKIE_SCOPE",
                self.site,
                "Metadata destination is outside this site's HTTPS boundary",
            ));
        }
        Ok(self
            .client
            .request(method, url.clone())
            .header(reqwest::header::REFERER, self.site.login_url())
            .header(reqwest::header::ACCEPT_ENCODING, "identity"))
    }
    async fn text(
        &self,
        request: reqwest::RequestBuilder,
        cancel: &CancellationToken,
    ) -> Result<(Url, String), Fault> {
        let response = tokio::select! {biased; _=cancel.cancelled()=>return Err(Fault::cancelled()), r=request.send()=>r.map_err(|e|Fault::network("site",e))?};
        match response.status().as_u16() {
            401 => {
                return Err(site_fault(
                    "AUTH_REQUIRED",
                    self.site,
                    "Access denied; authorize a site-scoped session via account.login / account.import, then retry",
                ));
            }
            403 | 461 => {
                return Err(site_fault(
                    "SITE_CHALLENGE",
                    self.site,
                    "Provider denied automated access; review the page in an authorized browser. This does not by itself prove login is required",
                ));
            }
            429 => {
                return Err(site_fault(
                    "RATE_LIMITED",
                    self.site,
                    "Provider rate limit; stop and retry later",
                ));
            }
            404 | 410 => {
                return Err(site_fault(
                    "CONTENT_UNAVAILABLE",
                    self.site,
                    "The shared resource is unavailable",
                ));
            }
            _ if !response.status().is_success() => {
                return Err(site_fault(
                    "SITE_HTTP_ERROR",
                    self.site,
                    "Provider returned a non-success status",
                ));
            }
            _ => {}
        }
        let url = response.url().clone();
        let data = bounded(response, PAGE_LIMIT, cancel).await?;
        let text = String::from_utf8(data)
            .map_err(|_| site_fault("SITE_CHANGED", self.site, "Metadata was not UTF-8"))?;
        if url.path().starts_with("/login") {
            return Err(site_fault(
                "AUTH_REQUIRED",
                self.site,
                "Provider redirected to login; import a scoped session",
            ));
        }
        Ok((url, text))
    }
    async fn get(&self, url: &Url, cancel: &CancellationToken) -> Result<(Url, String), Fault> {
        self.text(self.request(reqwest::Method::GET, url)?, cancel)
            .await
    }
    async fn post(
        &self,
        url: &str,
        body: Value,
        cancel: &CancellationToken,
    ) -> Result<Value, Fault> {
        let url = safe_url(url)?;
        // No POST redirect: a token-bearing JSON body must not be replayed onto
        // another endpoint, including another host within the same provider.
        let client = reqwest::Client::builder()
            .cookie_provider(self.jar.clone())
            .referer(false)
            .user_agent(DESKTOP_UA)
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| Fault::network("site", e))?;
        let _validated = self.request(reqwest::Method::POST, &url)?;
        let origin = url.origin().ascii_serialization();
        let request = client
            .post(url)
            .header(reqwest::header::ORIGIN, &origin)
            .header(reqwest::header::REFERER, format!("{origin}/"))
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .json(&body);
        let (_, text) = self.text(request, cancel).await?;
        serde_json::from_str(&text)
            .map_err(|_| site_fault("SITE_CHANGED", self.site, "Provider did not return JSON"))
    }
}
pub(crate) async fn bounded(
    response: reqwest::Response,
    limit: usize,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, Fault> {
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(Fault::new(
            "METADATA_TOO_LARGE",
            "site",
            "Metadata exceeds the bounded response limit",
        ));
    }
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    loop {
        let chunk = tokio::select! {biased; _=cancel.cancelled()=>return Err(Fault::cancelled()), r=stream.next()=>r};
        match chunk {
            Some(Ok(chunk)) if body.len() + chunk.len() <= limit => body.extend_from_slice(&chunk),
            Some(Ok(_)) => {
                return Err(Fault::new(
                    "METADATA_TOO_LARGE",
                    "site",
                    "Metadata exceeds the bounded response limit",
                ));
            }
            Some(Err(e)) => return Err(Fault::network("site", e)),
            None => return Ok(body),
        }
    }
}
#[derive(Debug)]
pub(super) struct Resolved {
    pub title: String,
    pub formats: Vec<Value>,
    pub assets: Vec<Source>,
    pub thumbnail: Option<String>,
}
impl Resolved {
    fn new(title: String) -> Self {
        Self {
            title,
            formats: vec![],
            assets: vec![],
            thumbnail: None,
        }
    }
}
fn asset(url: &str, name: String, referer: &str) -> Result<Source, Fault> {
    safe_url(url)?;
    Ok(Source {
        url: url.into(),
        name: Some(http::safe_name(&name)?),
        headers: BTreeMap::from([
            ("User-Agent".into(), DESKTOP_UA.into()),
            ("Referer".into(), referer.into()),
        ]),
    })
}
fn first_url(value: &Value) -> Option<&str> {
    value.as_array()?.iter().find_map(Value::as_str)
}
// Provider captions are not user-chosen filenames. Empty captions fall back to
// the stable work ID, and the title leaves room for gallery indexes/extensions.
fn site_title(value: &str, fallback: &str) -> Result<String, Fault> {
    let normalized = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let title = http::safe_name(&normalized).or_else(|_| http::safe_name(fallback))?;
    let mut end = title.len().min(160);
    while !title.is_char_boundary(end) {
        end -= 1;
    }
    Ok(title[..end].trim_end().to_owned())
}
fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}
fn number(value: &Value, key: &str) -> Option<u64> {
    value
        .get(key)
        .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
}
fn image_ext(url: &str) -> &'static str {
    let Ok(url) = Url::parse(url) else {
        return "jpg";
    };
    let path = url.path().to_ascii_lowercase();
    let resource = format!("{}?{}", path, url.query().unwrap_or_default()).to_ascii_lowercase();
    let tokens: Vec<_> = resource.split(['/', '?', '&', '=']).collect();
    let explicit_format = tokens
        .windows(2)
        .rev()
        .find_map(|pair| matches!(pair[0], "format" | "fm").then_some(pair[1]));
    for format in ["webp", "png", "heic", "avif", "gif", "jpeg", "jpg"] {
        if explicit_format == Some(format)
            || explicit_format.is_none() && path.ends_with(&format!(".{format}"))
        {
            return if format == "jpeg" { "jpg" } else { format };
        }
    }
    "jpg"
}
fn video_format(id: &str, url: &str, height: Option<u64>, size: Option<u64>) -> Value {
    let height = height.filter(|v| *v > 0);
    let size = size.filter(|v| *v > 0);
    json!({"format_id":id,"url":url,"ext":"mp4","vcodec":"unknown","acodec":"unknown","height":height,"filesize":size,"protocol":"https", "requires_explicit_quality":height.is_none() || id == "original"})
}
impl Engine {
    pub(crate) async fn inspect_site(
        &self,
        site: Site,
        source: &Source,
        cancel: &CancellationToken,
    ) -> Result<Probe, Fault> {
        if source.headers.keys().any(|h| {
            !matches!(
                h.to_ascii_lowercase().as_str(),
                "user-agent" | "accept" | "accept-language"
            )
        }) {
            return Err(site_fault(
                "COOKIE_SCOPE",
                site,
                "Use account.import for scoped site cookies, not global source headers",
            ));
        }
        if !source.headers.is_empty() {
            return Err(site_fault(
                "INVALID_ARGUMENT",
                site,
                "Site adapters use their own metadata headers; caller header overrides are not supported",
            ));
        }
        let mut url = input_url(&source.url)?;
        if url.port().is_some_and(|p| p != 443) {
            return Err(site_fault(
                "INVALID_URL",
                site,
                "Non-default site ports are not supported",
            ));
        }
        // Old HTTP share links are resolved over HTTPS without sending cookies
        // to their insecure URL first.
        if url.scheme() == "http" {
            url.set_scheme("https")
                .map_err(|_| site_fault("INVALID_URL", site, "Invalid share URL"))?;
        }
        let client = MetadataClient::new(site, self.site_jar(site)?)?;
        let resolved = match site {
            Site::Instagram => social::resolve(&client, &url, cancel).await?,
            Site::X => match social::resolve(&client, &url, cancel).await {
                Err(e)
                    if matches!(
                        e.code.as_str(),
                        "NO_MEDIA" | "CONTENT_UNAVAILABLE" | "SITE_CHANGED" | "AUTH_REQUIRED"
                    ) =>
                {
                    social::x_fallback(self, &url, cancel, e).await?
                }
                other => other?,
            },
            Site::Youtube | Site::Pan123 | Site::Bilibili | Site::Baidu | Site::Quark => {
                return Err(site_fault(
                    "SELECTION_REQUIRED",
                    site,
                    "Use dl pan list URL, then dl pan download URL --file-id ID --allow-save",
                ));
            }
            Site::Douyin => douyin::resolve(&client, url, cancel).await?,
            Site::Xiaohongshu => xiaohongshu::resolve(&client, url, cancel).await?,
            Site::Wechat => wechat::resolve(&client, url, cancel).await?,
            Site::Telegram => telegram::resolve(&client, url, cancel).await?,
        };
        // A single public Telegram media item is an ordinary native HTTP file:
        // size, validators and resume come from the CDN response. The signed
        // CDN URL is the private source of this probe.
        if matches!(site, Site::Telegram | Site::X | Site::Instagram) && resolved.assets.len() == 1
        {
            let asset = resolved.assets.into_iter().next().expect("one asset");
            let probe = http::inspect(&self.client, &asset, cancel).await?;
            self.store.put_probe(&probe, &asset)?;
            return Ok(probe);
        }
        self.save_site_metadata(site, resolved, source)
    }
    fn save_site_metadata(
        &self,
        site: Site,
        resolved: Resolved,
        source: &Source,
    ) -> Result<Probe, Fault> {
        if !resolved.assets.is_empty() {
            return self.register_collection_from(&resolved.title, resolved.assets, Some(source));
        }
        if resolved.formats.is_empty() {
            return Err(site_fault(
                "NO_MEDIA",
                site,
                "No downloadable media in the selected resource",
            ));
        }
        let value = json!({"title":resolved.title,"formats":resolved.formats,"thumbnail":resolved.thumbnail});
        let (probe, recipe) = media::parse(&value, source)?;
        self.store
            .put_document(&format!("media:{}", probe.id), &recipe)?;
        self.store.put_probe(&probe, source)?;
        Ok(probe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn image_extension_does_not_mistake_a_cdn_hostname_for_a_format() {
        assert_eq!(image_ext("https://sns-webpic.example/image"), "jpg");
        assert_eq!(image_ext("https://cdn.example/image/format/webp"), "webp");
        assert_eq!(
            image_ext("https://cdn.example/image.png?format=webp"),
            "webp"
        );
        assert_eq!(
            image_ext("https://cdn.example/image.png?signature=webp"),
            "png"
        );
        assert_eq!(image_ext("https://cdn.example/image.jpeg"), "jpg");
    }
    #[test]
    fn provider_routes_are_exact_hosts() {
        for (url, site) in [
            ("https://www.douyin.com/jingxuan?modal_id=123", Site::Douyin),
            ("https://xhslink.com/a/test", Site::Xiaohongshu),
            ("https://weixin.qq.com/sph/abc", Site::Wechat),
            ("https://t.me/telegram/459", Site::Telegram),
            ("https://telegram.me/s/durov/373", Site::Telegram),
        ] {
            assert_eq!(classify(url).unwrap(), Some(site));
        }
        assert!(
            classify("https://www.douyin.com.evil.test/video/1")
                .unwrap()
                .is_none()
        );
        assert!(classify("https://secret@www.douyin.com/video/1").is_err());
        assert!(!Site::Wechat.metadata_host("evil.qq.com"));
        assert!(!Site::Wechat.cookie_domain("qq.com"));
        assert!(!Site::Telegram.metadata_host("t.me.evil.test"));
        assert!(!Site::Telegram.cookie_domain("t.me"));
        assert!(
            Site::named("telegram").is_err(),
            "Telegram has no account route"
        );
        assert_eq!(
            input_url("复制此链接：https://v.douyin.com/example/。 打开观看")
                .unwrap()
                .as_str(),
            "https://v.douyin.com/example/"
        );
        assert!(input_url("两个链接 https://v.douyin.com/one/ https://v.douyin.com/two/").is_err());
        assert!(input_url("链接 https://evil.test/path").is_err());
    }
    #[test]
    fn site_gallery_is_saved_once_with_a_private_origin() {
        let temp = tempfile::tempdir().unwrap();
        let engine = Engine::open(temp.path()).unwrap();
        let origin = Source::url(
            "https://www.xiaohongshu.com/explore/fixture?xsec_token=PRIVATE_ORIGIN".into(),
        );
        let mut resolved = Resolved::new("gallery".into());
        resolved.assets.push(
            asset(
                "https://cdn.test/image.jpg?key=PRIVATE_ASSET",
                "image.jpg".into(),
                "https://www.xiaohongshu.com/",
            )
            .unwrap(),
        );
        let probe = engine
            .save_site_metadata(Site::Xiaohongshu, resolved, &origin)
            .unwrap();
        assert_eq!(probe.entries.len(), 1);
        assert!(!serde_json::to_string(&probe).unwrap().contains("PRIVATE"));
        assert_eq!(engine.store.probe(&probe.id).unwrap().1.url, origin.url);
        assert!(engine.tasks().unwrap().is_empty());
    }
    #[test]
    fn portrait_quality_uses_known_display_short_side() {
        let mut portrait = video_format("720", "https://cdn.test/a.mp4", Some(1280), Some(100));
        portrait["width"] = json!(720);
        let mut original = video_format("4k", "https://cdn.test/b.mp4", Some(3840), Some(200));
        original["width"] = json!(2160);
        let (probe, _) = media::parse(
            &json!({"title":"portrait", "formats":[portrait,original]}),
            &Source::url("https://weixin.qq.com/sph/test".into()),
        )
        .unwrap();
        let options = crate::model::Options::default();
        let selected = media::select(&probe, &options).unwrap();
        assert_eq!(selected.width, Some(720));
        assert_eq!(selected.height, Some(1280));
        assert_eq!(selected.resolution(), Some(720));
    }
    #[test]
    fn unverified_site_quality_requires_explicit_choice() {
        let (probe, _) = media::parse(&json!({"title":"fixture", "formats":[video_format("original", "https://cdn.test/video.mp4", None, Some(100))]}), &Source::url("https://www.douyin.com/video/1".into())).unwrap();
        let mut options = crate::model::Options::default();
        assert!(media::select(&probe, &options).is_err());
        options.quality = crate::model::Quality::Original;
        assert!(media::select(&probe, &options).is_ok());
        options.quality = crate::model::Quality::Balanced;
        options.variant = Some(probe.variants[0].id.clone());
        assert!(media::select(&probe, &options).is_ok());
    }
}
