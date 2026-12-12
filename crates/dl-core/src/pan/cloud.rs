//! Read-only share resolution. Account requests and payload clients are separate.
use super::{Entry, Listing, ShareRequest, fault};
use crate::{
    Engine, http,
    model::{Fault, Probe, Source},
    sites::Site,
};
use reqwest::{Client, RequestBuilder, Url};
use serde_json::Value;
use std::{collections::HashSet, time::Duration};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Provider {
    Baidu,
    Pan123,
    Mega,
    Quark,
}
impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Baidu => "baidu",
            Self::Pan123 => "123",
            Self::Mega => "mega",
            Self::Quark => "quark",
        }
    }
}
pub(super) fn provider(host: &str) -> Option<Provider> {
    let h = host.strip_prefix("www.").unwrap_or(host);
    match h {
        "pan.baidu.com" | "yun.baidu.com" => Some(Provider::Baidu),
        "123pan.com" | "123pan.cn" | "123684.com" | "123865.com" | "123912.com" | "123592.com" => {
            Some(Provider::Pan123)
        }
        "mega.nz" | "mega.co.nz" | "mega.io" => Some(Provider::Mega),
        "pan.quark.cn" => Some(Provider::Quark),
        _ if host
            .strip_suffix(".share.123pan.cn")
            .is_some_and(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit())) =>
        {
            Some(Provider::Pan123)
        }
        _ => None,
    }
}
pub(super) struct Link {
    pub personal: bool,
    pub provider: Provider,
    pub id: String,
    pub password: String,
    pub folder: bool,
    pub sub: Option<String>,
}
pub(super) fn invalid() -> Fault {
    fault("PAN_RESPONSE_INVALID", "Unexpected cloud service response")
}
pub(super) fn login(site: &str) -> Fault {
    fault("AUTH_REQUIRED", &format!("Run dl login {site}, then retry"))
}
fn identifier(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}
impl Link {
    pub fn parse(request: &ShareRequest) -> Result<Self, Fault> {
        if request.url.len() > 32768 || request.password.len() > 1024 || request.parent.len() > 4096
        {
            return Err(fault(
                "INVALID_ARGUMENT",
                "Cloud share input exceeds its size limit",
            ));
        }
        let url = crate::sites::input_url(&request.url)?;
        let bad = || {
            fault(
                "INVALID_ARGUMENT",
                "Expected an HTTPS cloud share link with a supported path",
            )
        };
        let host = url.host_str().ok_or_else(bad)?;
        let provider = provider(host).ok_or_else(bad)?;
        if url.scheme() != "https" || url.port().is_some() {
            return Err(bad());
        }
        if let Some(id) = request.personal_parent()? {
            return Ok(Self {
                personal: true,
                provider,
                id,
                password: String::new(),
                folder: true,
                sub: None,
            });
        }
        let parts: Vec<_> = url.path().trim_matches('/').split('/').collect();
        let mut password = request.password.clone();
        let query = |k: &str| {
            url.query_pairs()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.into_owned())
        };
        if password.is_empty() {
            password = query("pwd")
                .or_else(|| query("password"))
                .or_else(|| {
                    ["提取码", "提取碼", "访问码", "密码", "passcode"]
                        .iter()
                        .find_map(|label| {
                            let (_, tail) = request.url.split_once(label)?;
                            let value: String = tail
                                .trim_start_matches(|c: char| {
                                    c.is_whitespace() || ":：=".contains(c)
                                })
                                .chars()
                                .take_while(char::is_ascii_alphanumeric)
                                .collect();
                            (4..=8).contains(&value.len()).then_some(value)
                        })
                })
                .unwrap_or_default();
        }
        let mut folder = false;
        let mut sub = None;
        let id = match (provider, parts.as_slice()) {
            (Provider::Mega, [kind, id]) if matches!(*kind, "file" | "folder") => {
                folder = *kind == "folder";
                let mut fields = url.fragment().unwrap_or("").split('/');
                let key = fields.next().unwrap_or("");
                if !key.is_empty() {
                    password = key.to_owned();
                }
                if let Some(kind) = fields.next() {
                    if !folder || !matches!(kind, "file" | "folder") {
                        return Err(bad());
                    }
                    sub = Some(
                        fields
                            .next()
                            .filter(|s| identifier(s))
                            .ok_or_else(bad)?
                            .to_owned(),
                    );
                    if fields.next().is_some() {
                        return Err(bad());
                    }
                }
                id.to_string()
            }
            (Provider::Mega, [""]) => {
                let mut parts = url.fragment().unwrap_or("").split('!');
                folder = match parts.next() {
                    Some("F") => true,
                    Some("") => false,
                    _ => return Err(bad()),
                };
                let id = parts.next().ok_or_else(bad)?.to_owned();
                if let Some(k) = parts.next() {
                    password = k.to_owned();
                }
                sub = parts.next().map(str::to_owned);
                if parts.next().is_some() {
                    return Err(bad());
                }
                id
            }
            (Provider::Baidu, ["share" | "wap", "init"]) => {
                format!("1{}", query("surl").ok_or_else(bad)?)
            }
            (Provider::Pan123, ["123pan", id]) if host.ends_with(".share.123pan.cn") => {
                id.to_string()
            }
            (Provider::Quark | Provider::Pan123 | Provider::Baidu, ["s", id]) => id.to_string(),
            _ => return Err(bad()),
        };
        if !identifier(&id) || (provider == Provider::Mega && id.len() != 8) {
            return Err(bad());
        }
        Ok(Self {
            personal: false,
            provider,
            id,
            password,
            folder,
            sub,
        })
    }
}

pub(super) fn client() -> Result<Client, Fault> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .user_agent("Mozilla/5.0 Chrome/130.0.0.0 Safari/537.36")
        .build()
        .map_err(|e| Fault::network("pan", e))
}
pub(super) async fn json(req: RequestBuilder) -> Result<Value, Fault> {
    let mut response = req.send().await.map_err(|e| Fault::network("pan", e))?;
    if !response.status().is_success() {
        return Err(http::status_error("pan", response.status()));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| Fault::network("pan", e))?
    {
        if bytes.len() + chunk.len() > 8 << 20 {
            return Err(fault("PAN_LIST_LIMIT", "Cloud response exceeds 8 MiB"));
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}
pub(super) fn https(raw: &str) -> Result<Url, Fault> {
    Url::parse(raw)
        .ok()
        .filter(|u| {
            u.scheme() == "https"
                && u.host_str().is_some()
                && u.username().is_empty()
                && u.password().is_none()
                && u.port().is_none()
        })
        .ok_or_else(invalid)
}
pub(super) fn string(v: &Value) -> Result<&str, Fault> {
    v.as_str().filter(|s| !s.is_empty()).ok_or_else(invalid)
}
pub(super) fn number(v: &Value) -> Result<u64, Fault> {
    v.as_u64()
        .or_else(|| v.as_str()?.parse().ok())
        .ok_or_else(invalid)
}
pub(super) struct Item {
    pub entry: Entry,
    pub data: Value,
}
pub(super) struct Directory {
    pub items: Vec<Item>,
    pub info: Value,
}
pub(super) struct Payload {
    pub source: Source,
    pub retained_file: Option<Value>,
    pub mega_key: Option<[u8; 32]>,
}
pub(super) struct Cloud<'a> {
    pub(super) baidu_root: tokio::sync::OnceCell<(Value, Value)>,
    pub(super) mega_nodes: tokio::sync::OnceCell<Value>,
    #[cfg(test)]
    pub(super) test_endpoint: Option<String>,
    pub baidu_jar: Option<std::sync::Arc<reqwest::cookie::Jar>>,
    pub link: Link,
    pub client: Client,
    pub engine: &'a Engine,
}
impl<'a> Cloud<'a> {
    pub fn new(engine: &'a Engine, link: Link) -> Result<Self, Fault> {
        let baidu_jar = (link.provider == Provider::Baidu)
            .then(|| engine.site_jar(Site::Baidu))
            .transpose()?;
        let client = if let Some(jar) = &baidu_jar {
            Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(30))
                .user_agent("Mozilla/5.0 Chrome/130.0.0.0 Safari/537.36")
                .cookie_provider(jar.clone())
                .build()
                .map_err(|e| Fault::network("pan", e))?
        } else {
            client()?
        };
        Ok(Self {
            baidu_root: Default::default(),
            mega_nodes: Default::default(),
            engine,
            link,
            client,
            baidu_jar,
            #[cfg(test)]
            test_endpoint: None,
        })
    }
    pub(super) fn api_base<'b>(&'b self, base: &'b str) -> &'b str {
        #[cfg(test)]
        if let Some(url) = &self.test_endpoint {
            return url;
        }
        base
    }
    async fn directory(&self, parent: &str) -> Result<Directory, Fault> {
        let parent = if self.link.personal && parent == "0" {
            &self.link.id
        } else {
            parent
        };
        let dir = match self.link.provider {
            Provider::Baidu if self.link.personal => super::baidu::personal(self, parent).await?,
            Provider::Pan123 if self.link.personal => super::pan123::personal(self, parent).await?,
            Provider::Baidu => super::baidu::directory(self, parent).await?,
            Provider::Pan123 => super::pan123::directory(self, parent).await?,
            Provider::Mega => super::mega::directory(self, parent).await?,
            Provider::Quark => return Err(invalid()),
        };
        let mut ids = HashSet::new();
        if dir.items.len() > 10000 || dir.items.iter().any(|i| !ids.insert(&i.entry.id)) {
            return Err(invalid());
        }
        Ok(dir)
    }
    pub async fn list(&self, parent: String) -> Result<Listing, Fault> {
        Ok(Listing {
            provider: self.link.provider.name(),
            entries: self
                .directory(&parent)
                .await?
                .items
                .into_iter()
                .map(|i| i.entry)
                .collect(),
            parent,
        })
    }
    pub async fn inspect_share(
        &self,
        share: &ShareRequest,
        cancel: &CancellationToken,
    ) -> Result<Probe, Fault> {
        let dir = self.directory(&share.parent).await?;
        if let [item] = dir.items.as_slice()
            && !item.entry.is_dir
        {
            return self
                .file(item, &dir.info, share, None, cancel, &|_, _| Ok(()))
                .await
                .map(|v| v.probe);
        }
        self.engine
            .cloud_collection(share, dir.items.into_iter().map(|i| i.entry).collect())
    }
    pub async fn resolve(
        &self,
        req: &super::DownloadRequest,
        cancel: &CancellationToken,
        before_save: super::BeforeSave<'_>,
    ) -> Result<super::ResolvedFile, Fault> {
        let dir = self.directory(&req.share.parent).await?;
        let item = dir
            .items
            .iter()
            .find(|i| i.entry.id == req.file_id)
            .ok_or_else(|| fault("NOT_FOUND", "File is absent from this directory"))?;
        if item.entry.is_dir {
            return Err(select());
        }
        if item.entry.size > req.options.max_bytes {
            return Err(fault("BUDGET_EXCEEDED", "Cloud file exceeds budget"));
        }
        self.file(item, &dir.info, &req.share, Some(req), cancel, before_save)
            .await
    }
    async fn file(
        &self,
        item: &Item,
        info: &Value,
        share: &ShareRequest,
        req: Option<&super::DownloadRequest>,
        cancel: &CancellationToken,
        before_save: super::BeforeSave<'_>,
    ) -> Result<super::ResolvedFile, Fault> {
        let mut payload = match self.link.provider {
            Provider::Pan123 if self.link.personal => Payload {
                source: super::pan123::refresh_own(self.engine, &item.data).await?,
                retained_file: None,
                mega_key: None,
            },
            Provider::Baidu => super::baidu::payload(self, item, info).await?,
            Provider::Pan123 => super::pan123::payload(self, item, req, before_save).await?,
            Provider::Mega => super::mega::payload(self, item).await?,
            Provider::Quark => return Err(invalid()),
        };
        payload.source.name = Some(http::safe_name(&item.entry.name)?);
        let (mut probe, headers) =
            http::inspect_with_headers(&self.engine.client, &payload.source, cancel).await?;
        super::checksum::Checksum::save(
            self.engine,
            &probe.id,
            self.link.provider.name(),
            &headers,
            item.data["Etag"].as_str(),
        )?;
        if probe.size != Some(item.entry.size) {
            return Err(fault(
                "SOURCE_CHANGED",
                "CDN size differs from the share listing",
            ));
        }
        if let Some(key) = payload.mega_key {
            self.engine
                .store
                .put_document(&format!("mega:{}", probe.id), &key)?;
            probe.preview = false;
            probe.content_type = super::mega::TYPE.into();
        } else if self.link.provider == Provider::Baidu {
            if item.entry.size > super::baidu::RANGE_LIMIT && !probe.range {
                return Err(fault(
                    "UNSUPPORTED_TRANSPORT",
                    "Baidu requires ranged requests for this file",
                ));
            }
            probe.content_type = super::baidu::TYPE.into();
        }
        let retained_id = payload
            .retained_file
            .as_ref()
            .map(|file| number(&file["FileId"]).map(|id| id.to_string()))
            .transpose()?;
        let binding = if let Some(file) = payload.retained_file {
            super::Binding::Own123 { file }
        } else {
            super::Binding::Share {
                share: share.clone(),
                file_id: item.entry.id.clone(),
            }
        };
        self.engine
            .store
            .put_document(&format!("pan-binding:{}", probe.id), &binding)?;
        self.engine.store.put_probe(&probe, &payload.source)?;
        Ok(super::ResolvedFile {
            probe,
            cloud_copy_retained: retained_id.is_some(),
            cloud_file_id: retained_id,
        })
    }
}
fn select() -> Fault {
    fault(
        "SELECTION_REQUIRED",
        "Use dl pan list URL [--parent DIR], then dl pan download URL --file-id ID [--parent DIR]",
    )
}
