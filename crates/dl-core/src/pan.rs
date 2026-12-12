//! Quark share adapter. Saved cloud copies are retained, never deleted.
pub(crate) mod baidu;
pub(crate) mod checksum;
mod cloud;
pub(crate) mod concurrency;
mod drive;
mod folder;
pub mod gopeed;
pub use folder::FolderRequest;
pub(crate) mod mega;
pub mod pan123;
use crate::{
    Engine,
    model::{Fault, Options, Probe, Source, Task},
};
use cloud::{Cloud, Link, Provider};
use futures_util::StreamExt;
use reqwest::{Client, Method, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};
use tokio_util::sync::CancellationToken;

type BeforeSave<'a> = &'a (dyn Fn(&str, u64) -> Result<(), Fault> + Sync);
const BASE: &str = "https://drive-pc.quark.cn/1/clouddrive";
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) quark-cloud-drive/2.5.56 Chrome/100.0.4896.160 Electron/18.3.5.12-a038f7b798 Safari/537.36 Channel/pckk_other_ch";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShareRequest {
    pub url: String,
    #[serde(default)]
    pub password: String,
    #[serde(default = "root")]
    pub parent: String,
}
fn root() -> String {
    "0".into()
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
}
#[derive(Serialize)]
pub struct Listing {
    pub provider: &'static str,
    pub parent: String,
    pub entries: Vec<Entry>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadRequest {
    pub share: ShareRequest,
    pub file_id: String,
    /// Explicit consent to create a retained copy in the user's drive.
    #[serde(default)]
    pub allow_save: bool,
    #[serde(default = "root")]
    pub destination: String,
    #[serde(default)]
    pub options: Options,
}
#[derive(Serialize)]
pub struct ResolvedFile {
    pub probe: Probe,
    pub cloud_file_id: Option<String>,
    pub cloud_copy_retained: bool,
}
#[derive(Serialize)]
pub struct DownloadResult {
    pub task: Task,
    pub cloud_file_id: Option<String>,
    pub cloud_copy_retained: bool,
}
#[derive(Deserialize)]
struct Item {
    fid: String,
    file_name: String,
    size: u64,
    dir: bool,
    #[serde(default)]
    share_fid_token: String,
}
fn fault(code: &str, message: &str) -> Fault {
    Fault::new(code, "pan", message)
}
fn invalid() -> Fault {
    fault("PAN_RESPONSE_INVALID", "Quark returned an invalid response")
}
fn share_id(raw: &str) -> Result<String, Fault> {
    let u = Url::parse(raw).map_err(|_| fault("INVALID_ARGUMENT", "Expected a Quark share URL"))?;
    let parts: Vec<_> = u.path().trim_end_matches('/').split('/').collect();
    if u.scheme() != "https"
        || u.host_str() != Some("pan.quark.cn")
        || u.port().is_some()
        || !u.username().is_empty()
        || u.password().is_some()
        || parts.len() != 3
        || parts[1] != "s"
        || parts[2].is_empty()
        || !parts[2].bytes().all(|c| c.is_ascii_alphanumeric())
    {
        return Err(fault(
            "INVALID_ARGUMENT",
            "Expected https://pan.quark.cn/s/SHARE_ID",
        ));
    }
    Ok(parts[2].to_owned())
}
struct Quark {
    client: Client,
    base: String,
    cookies: BTreeMap<String, String>,
    cancel: CancellationToken,
}
impl Quark {
    fn new(cookie: &str, cancel: CancellationToken) -> Result<Self, Fault> {
        let mut cookies = BTreeMap::new();
        for part in cookie.trim().split(';').filter(|s| !s.trim().is_empty()) {
            let (key, value) = part
                .trim()
                .split_once('=')
                .ok_or_else(|| fault("INVALID_ARGUMENT", "Invalid Cookie file"))?;
            if key.is_empty()
                || key
                    .bytes()
                    .any(|b| !b.is_ascii_alphanumeric() && b != b'_' && b != b'-')
                || value.bytes().any(|b| b < 32 || b == 127)
            {
                return Err(fault("INVALID_ARGUMENT", "Invalid Cookie file"));
            }
            cookies.insert(key.to_owned(), value.to_owned());
        }
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| Fault::network("pan", e))?;
        Ok(Self {
            client,
            base: BASE.into(),
            cookies,
            cancel,
        })
    }
    fn cookie(&self) -> String {
        self.cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }
    async fn call(
        &mut self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
    ) -> Result<Value, Fault> {
        let mut req = self
            .client
            .request(method, format!("{}{path}", self.base))
            .query(&[("pr", "ucpro"), ("fr", "pc")])
            .query(query)
            .header("User-Agent", UA)
            .header("Referer", "https://pan.quark.cn/")
            .header("Origin", "https://pan.quark.cn");
        if !self.cookies.is_empty() {
            req = req.header("Cookie", self.cookie());
        }
        if let Some(body) = body {
            req = req
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err(Fault::cancelled()),
            result = async {
                let response = req.send().await.map_err(|e| Fault::network("pan", e))?;
                let status = response.status();
                if status.as_u16() == 401 { return Err(fault("AUTH_REQUIRED", "Quark login expired; run dl login quark")); }
                if !status.is_success() { return Err(fault("PAN_HTTP_ERROR", &format!("Quark HTTP status {}", status.as_u16()))); }
                for header in response.headers().get_all("set-cookie") {
                    if let Ok(header) = header.to_str()
                        && let Some((key, value)) = header.split(';').next().and_then(|s| s.split_once('='))
                        && key == "__puus" && !value.is_empty() {
                        // Only the known rotating download credential is accepted.
                        self.cookies.insert(key.into(), value.into());
                    }
                }
                let mut bytes = Vec::new();
                let mut stream = response.bytes_stream();
                while let Some(chunk) = stream.next().await {
                    let chunk = chunk.map_err(|e| Fault::network("pan", e))?;
                    if bytes.len() + chunk.len() > 4 * 1024 * 1024 { return Err(invalid()); }
                    bytes.extend_from_slice(&chunk);
                }
                let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
                let code = value["code"].as_i64().ok_or_else(invalid)?;
                if code != 0 {
                    let (name, message) = match code {
                        41007 | 41008 => ("PASSWORD_REQUIRED", "Share passcode is missing or incorrect"),
                        41006 => ("SHARE_NOT_FOUND", "Share is unavailable"),
                        31001 => ("AUTH_REQUIRED", "Quark login expired; run dl login quark"),
                        41017 => ("OWN_SHARE", "Share belongs to this account"),
                        _ => ("PAN_API_ERROR", "Quark rejected the operation"),
                    };
                    // Do not echo server messages: they may contain URLs or credentials.
                    return Err(fault(name, &format!("{message} (code {code})")));
                }
                Ok(value)
            } => result,
        }
    }
    async fn member(&mut self) -> Result<Value, Fault> {
        self.call(
            Method::GET,
            "/member",
            &[
                ("fetch_subscribe", "true".into()),
                ("fetch_identity", "true".into()),
            ],
            None,
        )
        .await
    }
    async fn token(&mut self, id: &str, password: &str) -> Result<String, Fault> {
        let v = self
            .call(
                Method::POST,
                "/share/sharepage/token",
                &[],
                Some(json!({"pwd_id":id,"passcode":password})),
            )
            .await?;
        text(&v["data"]["stoken"])
    }
    async fn items(
        &mut self,
        id: &str,
        token: &str,
        parent: &str,
    ) -> Result<(Vec<Item>, bool), Fault> {
        let mut items = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for page in 1..=100 {
            let v = self
                .call(
                    Method::GET,
                    "/share/sharepage/detail",
                    &[
                        ("pwd_id", id.into()),
                        ("stoken", token.into()),
                        ("pdir_fid", parent.into()),
                        ("_page", page.to_string()),
                        ("_size", "100".into()),
                        ("_fetch_total", "1".into()),
                        ("_sort", "file_type:asc,file_name:asc".into()),
                        ("force", "0".into()),
                    ],
                    None,
                )
                .await?;
            let list: Vec<Item> =
                serde_json::from_value(v["data"]["list"].clone()).map_err(|_| invalid())?;
            let count = list.len();
            if count > 100 {
                return Err(invalid());
            }
            for item in &list {
                if !seen.insert(item.fid.clone()) {
                    return Err(invalid());
                }
            }
            items.extend(list);
            if count < 100
                || v["metadata"]["_total"]
                    .as_u64()
                    .is_some_and(|n| n > 0 && items.len() as u64 >= n)
            {
                let owner = &v["data"]["is_owner"];
                return Ok((items, owner == true || owner.as_u64() == Some(1)));
            }
        }
        Err(fault(
            "PAN_LIST_LIMIT",
            "Directory exceeds the 100-page listing limit",
        ))
    }
    async fn resolve(
        &mut self,
        request: &DownloadRequest,
        before_save: BeforeSave<'_>,
    ) -> Result<(Source, String, bool, u64), Fault> {
        request.options.validate()?;
        if self.cookies.is_empty() {
            return Err(fault(
                "AUTH_REQUIRED",
                "Run dl login quark before downloading",
            ));
        }
        let id = share_id(&request.share.url)?;
        self.member().await?;
        let token = self.token(&id, &request.share.password).await?;
        let (items, is_owner) = self.items(&id, &token, &request.share.parent).await?;
        let item = items
            .into_iter()
            .find(|item| item.fid == request.file_id)
            .ok_or_else(|| fault("NOT_FOUND", "File ID not found in this share directory"))?;
        if item.dir {
            return Err(fault(
                "INVALID_ARGUMENT",
                "Select a file, not a directory; recursive download is not implemented",
            ));
        }
        crate::http::safe_name(&item.file_name)?;
        if item.size > request.options.max_bytes {
            return Err(fault("BUDGET_EXCEEDED", "File exceeds budget"));
        }
        // Quark's authenticated listing identifies the owner's share. Request
        // the original through the normal account download API without a save.
        if is_owner {
            let source = self.owned_source(&item.fid, item.file_name).await?;
            return Ok((source, item.fid, false, item.size));
        }
        if !request.allow_save {
            return Err(fault(
                "SAVE_CONSENT_REQUIRED",
                "Downloading may save a retained copy in your drive; specify allow_save",
            ));
        }
        if !crate::safety::cloud_save_allowed(
            request.allow_save,
            item.size,
            request.options.max_bytes,
        ) {
            return Err(fault(
                "BUDGET_EXCEEDED",
                "File exceeds budget; nothing was saved",
            ));
        }
        if item.share_fid_token.is_empty() {
            return Err(invalid());
        }
        before_save(&item.file_name, item.size)?;
        let saved = self.call(Method::POST, "/share/sharepage/save", &[], Some(json!({
            "fid_list":[item.fid],"fid_token_list":[item.share_fid_token],"to_pdir_fid":request.destination,
            "pwd_id":id,"stoken":token,"pdir_fid":request.share.parent,"scene":"link"
        }))).await;
        let (fid, retained) = match saved {
            Err(e) if e.code == "OWN_SHARE" => (item.fid, false),
            Err(e) => return Err(e),
            Ok(v) => {
                let task = text(&v["data"]["task_id"])?;
                let mut found = None;
                for retry in 0..60 {
                    let v = self
                        .call(
                            Method::GET,
                            "/task",
                            &[
                                ("task_id", task.clone()),
                                ("retry_index", retry.to_string()),
                            ],
                            None,
                        )
                        .await?;
                    if v["data"]["status"].as_i64() == Some(2) {
                        found = Some(text(&v["data"]["save_as"]["save_as_top_fids"][0])?);
                        break;
                    }
                    tokio::select! { _ = self.cancel.cancelled() => return Err(Fault::cancelled()), _ = tokio::time::sleep(Duration::from_millis(500)) => {} }
                }
                (
                    found.ok_or_else(|| {
                        fault(
                            "PAN_SAVE_TIMEOUT",
                            "Save timed out; check your drive before retrying",
                        )
                    })?,
                    true,
                )
            }
        };
        let source = self.owned_source(&fid, item.file_name).await?;
        Ok((source, fid, retained, item.size))
    }
    async fn owned_source(&mut self, fid: &str, name: String) -> Result<Source, Fault> {
        let v = self
            .call(
                Method::POST,
                "/file/download",
                &[("sys", "win32".into()), ("ve", "2.5.56".into())],
                Some(json!({"fids":[fid]})),
            )
            .await?;
        let url = text(&v["data"][0]["download_url"])?;
        validate_download_url(&url)?;
        let mut source = Source::url(url);
        source.name = Some(name);
        if Url::parse(&source.url).is_ok_and(|url| {
            url.host_str()
                .is_some_and(|host| host.ends_with(".quark.cn"))
        }) {
            source.headers.insert("Cookie".into(), self.cookie());
        }
        source.headers.insert("User-Agent".into(), UA.into());
        source
            .headers
            .insert("Referer".into(), "https://pan.quark.cn/".into());
        Ok(source)
    }
}
fn text(v: &Value) -> Result<String, Fault> {
    v.as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(invalid)
}
fn validate_download_url(raw: &str) -> Result<(), Fault> {
    let u = Url::parse(raw).map_err(|_| invalid())?;
    let host = u.host_str().unwrap_or("");
    // Never forward account cookies to an arbitrary URL supplied in a response.
    if u.scheme() != "https"
        || !u.username().is_empty()
        || u.password().is_some()
        || u.port().is_some()
        || !(host.ends_with(".quark.cn")
            || host.ends_with(".quark.com")
            || host.ends_with(".quarkcloud.com"))
    {
        return Err(fault(
            "PAN_UNTRUSTED_DOWNLOAD",
            "Download host is not on the Quark credential allowlist",
        ));
    }
    Ok(())
}
#[derive(Serialize, Deserialize)]
enum Binding {
    Share {
        share: ShareRequest,
        file_id: String,
    },
    Quark {
        #[serde(default)]
        account_id: Option<String>,
        fid: String,
        name: String,
    },
    Own123 {
        file: Value,
    },
}
pub(crate) fn is_cloud_host(host: &str) -> bool {
    cloud::provider(host).is_some()
}
impl Engine {
    pub(crate) async fn inspect_cloud(
        &self,
        source: &Source,
        cancel: &CancellationToken,
    ) -> Result<Option<crate::model::Probe>, Fault> {
        let url = crate::sites::input_url(&source.url)?;
        if !is_cloud_host(url.host_str().unwrap_or("")) {
            return Ok(None);
        }
        if !source.headers.is_empty() {
            return Err(fault("COOKIE_SCOPE", "Use dl login for cloud accounts"));
        }
        let req = ShareRequest {
            url: source.url.clone(),
            parent: root(),
            password: String::new(),
        };
        let link = Link::parse(&req)?;
        if link.provider == Provider::Quark {
            let listing = self.pan_list(req.clone(), cancel.clone()).await?;
            return self.cloud_collection(&req, listing.entries).map(Some);
        }
        let cloud = Cloud::new(self, link)?;
        tokio::select! {biased; _=cancel.cancelled()=>Err(Fault::cancelled()), v=cloud.inspect_share(&req,cancel)=>v.map(Some)}
    }

    pub async fn pan_list(
        &self,
        request: ShareRequest,
        cancel: CancellationToken,
    ) -> Result<Listing, Fault> {
        let link = Link::parse(&request)?;
        if link.provider != Provider::Quark {
            let cloud = Cloud::new(self, link)?;
            return tokio::select! {biased; _=cancel.cancelled()=>Err(Fault::cancelled()), v=cloud.list(request.parent)=>v};
        }
        if link.personal {
            return Quark::new(&self.quark_cookie()?, cancel)?
                .drive_list(link.id)
                .await;
        }
        let id = link.id;
        let mut api = Quark::new("", cancel)?;
        let token = api.token(&id, &link.password).await?;
        let entries = api
            .items(&id, &token, &request.parent)
            .await?
            .0
            .into_iter()
            .map(|i| Entry {
                id: i.fid,
                name: i.file_name,
                size: i.size,
                is_dir: i.dir,
            })
            .collect();
        Ok(Listing {
            provider: "quark",
            parent: request.parent,
            entries,
        })
    }
    pub async fn pan_resolve(
        &self,
        request: &DownloadRequest,
        cancel: CancellationToken,
    ) -> Result<ResolvedFile, Fault> {
        self.pan_resolve_guarded(request, cancel, &|_, _| Ok(()))
            .await
    }
    async fn pan_resolve_guarded(
        &self,
        request: &DownloadRequest,
        cancel: CancellationToken,
        before_save: BeforeSave<'_>,
    ) -> Result<ResolvedFile, Fault> {
        request.options.validate()?;
        let link = Link::parse(&request.share)?;
        if link.provider != Provider::Quark {
            let cloud = Cloud::new(self, link)?;
            return tokio::select! {biased; _=cancel.cancelled()=>Err(Fault::cancelled()),v=cloud.resolve(request,&cancel,before_save)=>v};
        }
        let mut request = request.clone();
        request.share.url = format!("https://pan.quark.cn/s/{}", link.id);
        request.share.password = link.password;
        let account_id = self
            .selected_quark()?
            .ok_or_else(|| cloud::login("quark"))?
            .id;
        let mut api = Quark::new(
            &self.pinned_quark(&account_id).quark_cookie()?,
            cancel.clone(),
        )?;
        let (source, fid, retained, size) = if link.personal {
            api.member().await?;
            let item = api
                .drive_list(link.id)
                .await?
                .entries
                .into_iter()
                .find(|e| e.id == request.file_id && !e.is_dir)
                .ok_or_else(|| {
                    fault(
                        "NOT_FOUND",
                        "Selected file is no longer in this drive directory",
                    )
                })?;
            if item.size > request.options.max_bytes {
                return Err(fault("BUDGET_EXCEEDED", "Drive file exceeds budget"));
            }
            let source = api.owned_source(&item.id, item.name).await?;
            (source, item.id, false, item.size)
        } else {
            api.resolve(&request, before_save).await.map_err(|mut e| {
                if request.allow_save {
                    e.cause_chain.push(
                    "If a save request was sent, inspect the cloud destination before retrying."
                        .into(),
                );
                }
                e
            })?
        };
        let result = async {
            let (probe, headers) =
                crate::http::inspect_with_headers(&self.client, &source, &cancel).await?;
            checksum::Checksum::save(self, &probe.id, "quark", &headers, None)?;
            if probe.size != Some(size) {
                return Err(fault(
                    "SOURCE_CHANGED",
                    "Quark CDN size differs from the share listing",
                ));
            }
            self.store.put_document(
                &format!("pan-binding:{}", probe.id),
                &Binding::Quark {
                    account_id: Some(account_id),
                    fid: fid.clone(),
                    name: probe.name.clone(),
                },
            )?;
            self.store.put_probe(&probe, &source)?;
            Ok(ResolvedFile {
                probe,
                cloud_file_id: Some(fid),
                cloud_copy_retained: retained,
            })
        }
        .await;
        result.map_err(|mut e| {
            if retained {
                e.cause_chain
                    .push("A retained copy was saved in your cloud destination.".into());
            }
            e
        })
    }
    pub async fn enqueue_pan(
        &self,
        req: &DownloadRequest,
        cancel: CancellationToken,
    ) -> Result<Value, Fault> {
        let resolved = self.pan_resolve(req, cancel).await?;
        let mut input = json!(req.options);
        input["id"] = json!(resolved.probe.id);
        let job = self.submit_job("download_probe", input, None)?;
        Ok(
            json!({"job":job,"cloud_file_id":resolved.cloud_file_id,"cloud_copy_retained":resolved.cloud_copy_retained}),
        )
    }
    pub async fn pan_download(
        &self,
        request: DownloadRequest,
        cancel: CancellationToken,
    ) -> Result<DownloadResult, Fault> {
        let _guard = self.store.lock()?;
        let resolved = self.pan_resolve(&request, cancel.clone()).await?;
        let (_, source) = self.store.probe(&resolved.probe.id)?;
        let task = self
            .start(resolved.probe, source, request.options, cancel)
            .await
            .map_err(|mut e| {
                if resolved.cloud_copy_retained {
                    e.cause_chain
                        .push("The cloud copy is retained. Resume by task ID if available.".into())
                }
                e
            })?;
        Ok(DownloadResult {
            task,
            cloud_file_id: resolved.cloud_file_id,
            cloud_copy_retained: resolved.cloud_copy_retained,
        })
    }
    fn cloud_collection(&self, share: &ShareRequest, entries: Vec<Entry>) -> Result<Probe, Fault> {
        if entries.is_empty() {
            return Err(fault("EMPTY_SHARE", "Cloud directory is empty"));
        }
        let probe = Probe {
            id: uuid::Uuid::new_v4().to_string(),
            name: "Cloud share".into(),
            size: None,
            range: false,
            content_type: "application/x-dl-collection".into(),
            etag: None,
            last_modified: None,
            variants: vec![],
            preview: false,
            entries: entries
                .iter()
                .map(|e| {
                    Ok(crate::model::Entry {
                        id: e.id.clone(),
                        title: crate::http::safe_name(&e.name)?,
                    })
                })
                .collect::<Result<_, Fault>>()?,
        };
        self.store
            .put_document(&format!("pan-directory:{}", probe.id), &(share, entries))?;
        self.store
            .put_probe(&probe, &Source::url(share.url.clone()))?;
        Ok(probe)
    }
    fn quark_binding_account(
        &self,
        probe_id: &str,
        account: Option<&str>,
    ) -> Result<Engine, Fault> {
        if let Some(id) = account {
            return Ok(self.pinned_quark(id));
        }
        // Pre-profile bindings have no identity. Only associate them with the
        // migrated default when the private source recorded that same grant.
        let legacy = self.pinned_quark(crate::store::quark_accounts::LEGACY_ID);
        let (_, source) = self.store.probe(probe_id)?;
        let grant = source
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
            .and_then(|(_, v)| v.split(';').find_map(|p| p.trim().strip_prefix("__pus=")))
            .filter(|v| !v.is_empty());
        if let Some(account) = legacy.selected_quark()?
            && grant.is_some_and(|v| {
                account
                    .cookies
                    .iter()
                    .any(|c| c.name == "__pus" && c.value == v)
            })
        {
            return Ok(legacy);
        }
        Err(fault(
            "ACCOUNT_UNAVAILABLE",
            "The older cloud file cannot be attributed to this account. Resolve the share again.",
        ))
    }
    /// Resolve a previously bound file without any remote save or deletion.
    pub(crate) async fn refreshed_cloud_source(
        &self,
        probe_id: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<Source>, Fault> {
        let Some(binding) = self
            .store
            .optional_document::<Binding>(&format!("pan-binding:{probe_id}"))?
        else {
            return Ok(None);
        };
        let operation = async {
            match binding {
                Binding::Quark {
                    fid,
                    name,
                    account_id,
                } => {
                    let cookie = self
                        .quark_binding_account(probe_id, account_id.as_deref())?
                        .quark_cookie()?;
                    if cookie.is_empty() {
                        return Err(cloud::login("quark"));
                    }
                    let mut api = Quark::new(&cookie, cancel.clone())?;
                    api.member().await?;
                    api.owned_source(&fid, name).await
                }
                Binding::Own123 { file } => pan123::refresh_own(self, &file).await,
                Binding::Share { share, file_id } => {
                    let request = DownloadRequest {
                        share,
                        file_id,
                        allow_save: false,
                        destination: root(),
                        options: Options {
                            max_bytes: u64::MAX,
                            ..Options::default()
                        },
                    };
                    let resolved = self.pan_resolve(&request, cancel.clone()).await?;
                    let (old, _) = self.store.probe(probe_id)?;
                    if self.mega_key(&old)? != self.mega_key(&resolved.probe)? {
                        return Err(fault("SOURCE_CHANGED", "MEGA file key changed"));
                    }
                    self.store
                        .probe(&resolved.probe.id)
                        .map(|(_, source)| source)
                }
            }
        };
        tokio::select! {biased; _=cancel.cancelled()=>Err(Fault::cancelled()), v=operation=>v.map(Some)}
    }
    pub(crate) async fn expand_cloud(
        &self,
        id: &str,
        entry: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<Probe>, Fault> {
        let Some((mut share, entries)) = self
            .store
            .optional_document::<(ShareRequest, Vec<Entry>)>(&format!("pan-directory:{id}"))?
        else {
            return Ok(None);
        };
        let e = entries
            .into_iter()
            .find(|e| e.id == entry)
            .ok_or_else(|| fault("NOT_FOUND", "Missing cloud entry"))?;
        if e.is_dir {
            share.parent = e.id;
            let list = self.pan_list(share.clone(), cancel.clone()).await?;
            return self.cloud_collection(&share, list.entries).map(Some);
        }
        let request = DownloadRequest {
            share,
            file_id: e.id,
            options: Options {
                max_bytes: u64::MAX,
                ..Options::default()
            },
            allow_save: false,
            destination: root(),
        };
        self.pan_resolve(&request, cancel.clone())
            .await
            .map(|r| Some(r.probe))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn links_and_credentials_are_restricted() {
        assert_eq!(
            share_id("https://pan.quark.cn/s/abc123?pwd=x").unwrap(),
            "abc123"
        );
        for url in [
            "http://pan.quark.cn/s/a",
            "https://pan.quark.cn.evil/s/a",
            "https://user@pan.quark.cn/s/a",
            "https://pan.quark.cn/s/",
        ] {
            assert!(share_id(url).is_err());
        }
        assert!(validate_download_url("https://download.quark.cn/a").is_ok());
        for url in [
            "http://download.quark.cn/a",
            "https://evilquark.cn/a",
            "https://quark.cn.evil/a",
        ] {
            assert!(validate_download_url(url).is_err());
        }
        assert!(Quark::new("x=secret\r\nInjected: yes", CancellationToken::new()).is_err());
    }
    #[tokio::test]
    async fn consent_and_login_before_network() {
        let mut api = Quark::new("", CancellationToken::new()).unwrap();
        let mut request = DownloadRequest {
            share: ShareRequest {
                url: "https://pan.quark.cn/s/abc".into(),
                password: String::new(),
                parent: root(),
            },
            file_id: "f".into(),
            allow_save: false,
            destination: root(),
            options: Options::default(),
        };
        assert_eq!(
            api.resolve(&request, &|_, _| Ok(()))
                .await
                .unwrap_err()
                .code,
            "AUTH_REQUIRED"
        );
        request.allow_save = true;
        assert_eq!(
            api.resolve(&request, &|_, _| Ok(()))
                .await
                .unwrap_err()
                .code,
            "AUTH_REQUIRED"
        );
    }
    // Bounded HTTP fixture exercises actual request serialization and response parsing.
    pub(super) async fn fixture(
        responses: Vec<(&'static str, Value)>,
    ) -> (Quark, tokio::task::JoinHandle<Vec<String>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let mut requests = Vec::new();
            for (path, value) in responses {
                let (mut socket, _) =
                    tokio::time::timeout(Duration::from_secs(3), listener.accept())
                        .await
                        .unwrap()
                        .unwrap();
                let mut bytes = Vec::new();
                let mut buffer = [0; 4096];
                loop {
                    let n = socket.read(&mut buffer).await.unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&buffer[..n]);
                    if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                        let header = String::from_utf8_lossy(&bytes[..end]);
                        let size: usize = header
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|n| n.trim().parse().unwrap())
                            })
                            .unwrap_or(0);
                        if bytes.len() >= end + 4 + size {
                            break;
                        }
                    }
                }
                let request = String::from_utf8(bytes).unwrap();
                assert!(
                    request.lines().next().unwrap().contains(path),
                    "unexpected API path"
                );
                requests.push(request);
                let body = value.to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nSet-Cookie: __puus=fresh; Secure; Path=/\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            }
            requests
        });
        let mut api = Quark::new("__pus=private", CancellationToken::new()).unwrap();
        api.base = format!("http://{address}");
        (api, handle)
    }
    #[tokio::test]
    async fn native_provider_listings_keep_private_inputs_out_of_results() {
        let home = tempfile::tempdir().unwrap();
        let engine = Engine::open(home.path()).unwrap();
        for (url, steps) in [
            (
                "https://pan.baidu.com/s/1abc?pwd=TEST",
                vec![
                    ("/s/1abc", json!({})),
                    (
                        "/share/verify?",
                        json!({"errno":0,"randsk":"SYNTHETIC_PROOF"}),
                    ),
                    (
                        "/share/list?",
                        json!({"errno":0,"uk":"12","share_id":13,"list":[{"fs_id":"27","server_filename":"sample","size":"8","isdir":"0"}]}),
                    ),
                ],
            ),
            (
                "https://www.123pan.com/s/abc?pwd=TEST",
                vec![(
                    "/share/get?",
                    json!({"code":0,"data":{"Next":"-1","InfoList":[{"FileId":27,"FileName":"sample","Type":0,"Size":8,"S3KeyFlag":"SYNTHETIC_PROOF"}]}}),
                )],
            ),
            (
                "https://mega.nz/file/abcd1234#MDAwMDAwMDCLAoVi2py1mjAxMjM0NTY3gwuPadaRu5U",
                vec![(
                    "/?id=",
                    json!([{"s":26,"at":"VkgP3_CiadmYaOwCfWuRxHTrRtcB81lGH7RpD8MXG1Y"}]),
                )],
            ),
        ] {
            let req = ShareRequest {
                url: url.into(),
                parent: root(),
                password: String::new(),
            };
            let mut cloud = Cloud::new(&engine, Link::parse(&req).unwrap()).unwrap();
            let (fixture, server) = fixture(steps).await;
            cloud.test_endpoint = Some(fixture.base);
            let list = cloud.list(root()).await.unwrap();
            let result = serde_json::to_string(&list).unwrap();
            assert_eq!(list.entries.len(), 1);
            assert!(!result.contains("TEST") && !result.contains("SYNTHETIC_PROOF"));
            let requests = server.await.unwrap();
            if list.provider == "mega" {
                assert_eq!(list.entries[0].name, "cloud.txt");
                assert!(!requests[0].contains(url.split_once('#').unwrap().1));
            }
        }
    }
    #[test]
    fn share_text_and_access_codes_are_scoped_to_one_link() {
        let req = ShareRequest {
            url: "链接 https://pan.baidu.com/s/1Test 提取码：ab12".into(),
            password: String::new(),
            parent: root(),
        };
        assert_eq!(Link::parse(&req).unwrap().password, "ab12");
        for url in [
            "https://evil.test/s/abc",
            "https://user@pan.baidu.com/s/1abc",
            "https://www.123pan.com:999/s/test",
            "https://mega.nz/files/private",
        ] {
            assert!(
                Link::parse(&ShareRequest {
                    url: url.into(),
                    ..req.clone()
                })
                .is_err()
            );
        }
    }
    fn request() -> DownloadRequest {
        DownloadRequest {
            share: ShareRequest {
                url: "https://pan.quark.cn/s/abc".into(),
                password: "pw".into(),
                parent: "nested".into(),
            },
            file_id: "f".into(),
            allow_save: true,
            destination: "dest".into(),
            options: Options::default(),
        }
    }
    fn setup() -> Vec<(&'static str, Value)> {
        vec![
            ("/member?", json!({"code":0,"data":{}})),
            (
                "/share/sharepage/token?",
                json!({"code":0,"data":{"stoken":"private-token"}}),
            ),
            (
                "/share/sharepage/detail?",
                json!({"code":0,"data":{"list":[{"fid":"f","file_name":"example.bin","size":42,"dir":false,"share_fid_token":"fresh-file-token"}]}}),
            ),
        ]
    }
    #[tokio::test]
    async fn owner_listing_skips_remote_save_and_consent() {
        let mut responses = setup();
        responses[2].1["data"]["is_owner"] = json!(1);
        responses.push((
            "/file/download?",
            json!({"code":0,"data":[{"download_url":"https://download.quark.cn/test"}]}),
        ));
        let (mut api, server) = fixture(responses).await;
        let mut req = request();
        req.allow_save = false;
        let (_, fid, copy, _) = api
            .resolve(&req, &|_, _| panic!("unexpected cloud write"))
            .await
            .unwrap();
        assert_eq!(fid, "f");
        assert!(!copy);
        assert_eq!(server.await.unwrap().len(), 4);
    }
    #[tokio::test]
    async fn resolve_share_with_authenticated_tokens_and_retained_copy() {
        let mut responses = setup();
        responses.extend([
            ("/share/sharepage/save?", json!({"code":0,"data":{"task_id":"save-job"}})),
            ("/task?", json!({"code":0,"data":{"status":2,"save_as":{"save_as_top_fids":["saved-f"]}}})),
            ("/file/download?", json!({"code":0,"data":[{"download_url":"https://download.quark.cn/test?secret=url-token"}]})),
        ]);
        let (mut api, server) = fixture(responses).await;
        let (source, fid, retained, _) = api.resolve(&request(), &|_, _| Ok(())).await.unwrap();
        assert_eq!(fid, "saved-f");
        assert!(retained);
        assert_eq!(source.name.as_deref(), Some("example.bin"));
        assert!(source.headers["Cookie"].contains("__puus=fresh"));
        let requests = server.await.unwrap();
        assert!(requests[2].contains("pdir_fid=nested"));
        let body: Value =
            serde_json::from_str(requests[3].split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body["fid_token_list"][0], "fresh-file-token");
        assert_eq!(body["to_pdir_fid"], "dest");
        assert_eq!(body["pdir_fid"], "nested");
        assert!(requests[1].contains("__puus=fresh"));
    }
    #[tokio::test]
    async fn budget_prevents_save_and_own_share_is_not_a_copy() {
        let (mut api, server) = fixture(setup()).await;
        let mut limited = request();
        limited.options.max_bytes = 41;
        assert_eq!(
            api.resolve(&limited, &|_, _| Ok(()))
                .await
                .unwrap_err()
                .code,
            "BUDGET_EXCEEDED"
        );
        assert_eq!(server.await.unwrap().len(), 3);
        let mut responses = setup();
        responses.extend([
            ("/share/sharepage/save?", json!({"code":41017})),
            (
                "/file/download?",
                json!({"code":0,"data":[{"download_url":"https://download.quark.cn/test"}]}),
            ),
        ]);
        let (mut api, server) = fixture(responses).await;
        let (_, fid, retained, _) = api.resolve(&request(), &|_, _| Ok(())).await.unwrap();
        assert_eq!(fid, "f");
        assert!(!retained);
        assert_eq!(server.await.unwrap().len(), 5);
    }
    #[tokio::test]
    async fn provider_errors_are_redacted_and_cancel_is_bounded() {
        let (mut api, server) = fixture(vec![(
            "/share/sharepage/token?",
            json!({"code":41008,"message":"private-token password"}),
        )])
        .await;
        let error = api.token("abc", "pw").await.unwrap_err();
        assert_eq!(error.code, "PASSWORD_REQUIRED");
        assert!(
            !serde_json::to_string(&error)
                .unwrap()
                .contains("private-token")
        );
        server.await.unwrap();
        api.cancel.cancel();
        assert_eq!(api.token("abc", "pw").await.unwrap_err().code, "CANCELLED");
    }
}
