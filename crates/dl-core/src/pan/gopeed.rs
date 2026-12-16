//! Private bridge tickets. Browsing creates only immutable selections. Only
//! an authenticated start event may bind a file or authorize a remote save.
use super::{DownloadRequest, Link, Provider, ShareRequest, checksum::Checksum, fault, mega};
use crate::{
    Engine, http,
    model::{Fault, Options, Probe},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Read, Seek, SeekFrom, Write},
    path::PathBuf,
};
use tokio_util::sync::CancellationToken;

pub const BLOCK: u64 = 4 << 20;

// A local HTTP body can disappear while its current block is still arriving.
// Only an already admitted attempt may outlive that body. Waiting for a stripe,
// waiting for capacity, refreshing a URL and starting a retry require demand.
struct BlockDemand {
    client: CancellationToken,
    shutdown: CancellationToken,
}
impl BlockDemand {
    async fn abandoned(&self) {
        self.client.cancelled().await;
        // Bound the remaining lifetime even when a peer trickles data forever.
        tokio::time::sleep(std::time::Duration::from_secs(90)).await;
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Ticket {
    #[serde(default)]
    quark_account_id: Option<String>,
    group: String,
    share: ShareRequest,
    file_id: String,
    name: String,
    size: u64,
    // Persist before a non-idempotent provider request. A crash cannot turn
    // the next Gopeed resume into a second automatic cloud save.
    read_key: String,
    save_pending: bool,
    probe: Option<String>,
}
#[derive(Serialize)]
pub struct Choice {
    pub read_key: String,
    pub ticket: String,
    pub path: String,
    pub name: String,
    pub size: u64,
}
#[derive(Serialize)]
pub struct Ready {
    pub size: u64,
    pub direct: Option<super::super::handoff::HandoffFile>,
}
#[derive(Default, Serialize, Deserialize)]
struct Cache {
    blocks: BTreeMap<u64, [u8; 32]>,
    released: bool,
    complete: bool,
    failed: bool,
}
pub fn provider(url: &str) -> Option<&'static str> {
    let url = crate::sites::input_url(url).ok()?;
    super::cloud::provider(url.host_str()?).map(|p| p.name())
}
fn ticket_key(id: &str) -> Result<String, Fault> {
    if uuid::Uuid::parse_str(id)
        .ok()
        .is_none_or(|u| u.to_string() != id)
    {
        return Err(fault("NOT_FOUND", "Unknown cloud file"));
    }
    Ok(format!("gopeed-file:{id}"))
}
impl Engine {
    pub async fn gopeed_share(
        &self,
        url: String,
        password: String,
        cancel: CancellationToken,
    ) -> Result<Vec<Choice>, Fault> {
        let share = ShareRequest {
            url,
            password,
            parent: "0".into(),
        };
        let personal = Link::parse(&share)?.personal;
        let pinned = if personal && provider(&share.url) == Some("quark") {
            Some(
                self.selected_quark()?
                    .ok_or_else(|| super::cloud::login("quark"))?
                    .id,
            )
        } else {
            None
        };
        let engine = pinned.as_deref().map(|id| self.pinned_quark(id));
        let (files, _) = engine
            .as_ref()
            .unwrap_or(self)
            .walk_share(&share, &[], &[], 10_000, cancel)
            .await?;
        if files.is_empty() {
            return Err(fault("EMPTY_SHARE", "The shared folder contains no files"));
        }
        let group = uuid::Uuid::new_v4().to_string();
        let mut records = Vec::with_capacity(files.len());
        let mut choices = Vec::with_capacity(files.len());
        for file in files {
            let name = file
                .path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(|| fault("INVALID_NAME", "Invalid cloud filename"))?
                .to_owned();
            let path = file
                .path
                .parent()
                .unwrap_or(std::path::Path::new(""))
                .to_string_lossy()
                .replace('\\', "/");
            let id = uuid::Uuid::new_v4().to_string();
            let read_key = uuid::Uuid::new_v4().simple().to_string();
            let ticket = Ticket {
                quark_account_id: pinned.clone(),
                group: group.clone(),
                read_key: read_key.clone(),
                share: ShareRequest {
                    parent: file.parent,
                    ..share.clone()
                },
                file_id: file.id,
                name: name.clone(),
                size: file.size,
                save_pending: false,
                probe: None,
            };
            records.push((ticket_key(&id)?, ticket));
            choices.push(Choice {
                read_key,
                ticket: id,
                path,
                name,
                size: file.size,
            })
        }
        self.store.put_documents(&records)?;
        Ok(choices)
    }
    fn ticket(&self, id: &str) -> Result<Ticket, Fault> {
        self.store
            .optional_document(&ticket_key(id)?)?
            .ok_or_else(|| fault("NOT_FOUND", "Unknown cloud file"))
    }
    pub fn gopeed_can_read(&self, id: &str, provided: &str) -> bool {
        self.ticket(id).is_ok_and(|t| {
            t.read_key.len() == provided.len()
                && t.read_key
                    .bytes()
                    .zip(provided.bytes())
                    .fold(0u8, |d, (x, y)| d | (x ^ y))
                    == 0
        })
    }
    pub fn gopeed_group(&self, id: &str) -> Result<String, Fault> {
        let ticket = self.ticket(id)?;
        Ok(match ticket.quark_account_id {
            Some(account) => format!("{}:{account}", ticket.group),
            None => ticket.group,
        })
    }
    pub async fn gopeed_release(&self, id: &str, cancel: &CancellationToken) -> Result<(), Fault> {
        self.ticket(id)?;
        let _lock = self.ticket_lock(id, "lock", cancel).await?;
        let key = format!("gopeed-blocks:{id}");
        if let Some(mut cache) = self.store.optional_document::<Cache>(&key)?
            && cache.complete
        {
            cache.released = true;
            self.store.put_document(&key, &cache)?;
            match std::fs::remove_file(self.cache_dir(id)?.join("payload.part")) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(Fault::io("bridge cache", e)),
            }
        }
        Ok(())
    }
    pub fn gopeed_quark_login_name(&self, id: &str) -> Result<String, Fault> {
        let ticket = self.ticket(id)?;
        if let Some(account) = ticket.quark_account_id {
            return self.pinned_quark(&account).quark_login_name();
        }
        if let Some(probe) = ticket.probe
            && let Some(super::Binding::Quark { account_id, .. }) = self
                .store
                .optional_document(&format!("pan-binding:{probe}"))?
        {
            return self
                .quark_binding_account(&probe, account_id.as_deref())?
                .quark_login_name();
        }
        self.quark_login_name()
    }
    pub fn gopeed_provider(&self, id: &str) -> Result<&'static str, Fault> {
        Ok(Link::parse(&self.ticket(id)?.share)?.provider.name())
    }
    fn cache_dir(&self, id: &str) -> Result<PathBuf, Fault> {
        ticket_key(id)?;
        let path = self.data_dir().join("gopeed-cache").join(id);
        std::fs::create_dir_all(&path).map_err(|e| Fault::io("bridge", e))?;
        Ok(path)
    }
    async fn ticket_lock(
        &self,
        id: &str,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<std::fs::File, Fault> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.cache_dir(id)?.join(key))
            .map_err(|e| Fault::io("bridge", e))?;
        loop {
            match fs2::FileExt::try_lock_exclusive(&file) {
                Ok(()) => return Ok(file),
                Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {}
                Err(e) => return Err(Fault::io("bridge", e)),
            }
            tokio::select! {_=cancel.cancelled()=>return Err(Fault::cancelled()),_=tokio::time::sleep(std::time::Duration::from_millis(35))=>{}}
        }
    }
    pub fn active_cloud_transfers(&self) -> Vec<serde_json::Value> {
        self.limits.active()
    }
    pub fn configure_cloud_connections(&self, id: &str, connections: u8) -> Result<(), Fault> {
        if connections > 16 {
            return Err(fault(
                "INVALID_ARGUMENT",
                "Cloud connections must be 0 (automatic) or 1..16",
            ));
        }
        let limit = if self.gopeed_provider(id)? == "baidu" {
            1
        } else {
            connections
        };
        self.limits.get(id).configure(limit);
        Ok(())
    }
    pub async fn gopeed_start(
        &self,
        id: &str,
        allow_save: bool,
        max_bytes: u64,
        cancel: &CancellationToken,
    ) -> Result<Ready, Fault> {
        self.ticket(id)?;
        let _lock = self.ticket_lock(id, "lock", cancel).await?;
        let mut ticket = self.ticket(id)?;
        if max_bytes == 0 || ticket.size > max_bytes {
            return Err(fault(
                "BUDGET_EXCEEDED",
                "Selected file exceeds the extension byte limit",
            ));
        }
        let provider = Link::parse(&ticket.share)?.provider;
        if ticket.save_pending {
            return Err(fault(
                "PAN_SAVE_UNCERTAIN",
                "Inspect your drive before starting a new selection; an earlier save may have completed",
            ));
        }
        let resuming = ticket.probe.is_some();
        if ticket.probe.is_none() {
            let req = DownloadRequest {
                share: ticket.share.clone(),
                file_id: ticket.file_id.clone(),
                allow_save,
                destination: "0".into(),
                options: Options {
                    max_bytes: ticket.size.max(1),
                    ..Options::default()
                },
            };
            let pinned;
            let resolver = if provider == Provider::Quark {
                let id = match &ticket.quark_account_id {
                    Some(id) => id.clone(),
                    None => {
                        let selected = self
                            .selected_quark()?
                            .ok_or_else(|| super::cloud::login("quark"))?;
                        ticket.quark_account_id = Some(selected.id.clone());
                        self.store.put_document(&ticket_key(id)?, &ticket)?;
                        selected.id
                    }
                };
                pinned = self.pinned_quark(&id);
                &pinned
            } else {
                self
            };
            let before_save = |name: &str, size: u64| {
                if http::safe_name(name)? != ticket.name || size != ticket.size {
                    return Err(fault(
                        "SOURCE_CHANGED",
                        "Selected cloud file changed before save",
                    ));
                }
                let mut pending = ticket.clone();
                pending.save_pending = true;
                self.store.put_document(&ticket_key(id)?, &pending)
            };
            let result = resolver
                .pan_resolve_guarded(&req, cancel.clone(), &before_save)
                .await?;
            if result.probe.name != ticket.name || result.probe.size != Some(ticket.size) {
                return Err(fault(
                    "SOURCE_CHANGED",
                    "Selected file changed since listing",
                ));
            }
            ticket.probe = Some(result.probe.id);
            ticket.save_pending = false;
            self.store.put_document(&ticket_key(id)?, &ticket)?;
        }
        let (probe, mut source) = self.store.probe(ticket.probe.as_deref().unwrap())?;
        let checksum = self
            .store
            .optional_document::<Checksum>(&format!("cloud-checksum:{}", probe.id))?;
        let cache = self
            .store
            .optional_document::<Cache>(&format!("gopeed-blocks:{id}"))?
            .unwrap_or_default();
        if cache.failed {
            return Err(fault(
                "INTEGRITY_ERROR",
                "Cloud integrity verification failed; partial bytes retained",
            ));
        }
        if resuming && (!cache.complete || cache.released) {
            let inspect = tokio::time::timeout(
                std::time::Duration::from_secs(9),
                http::inspect(&self.client, &source, cancel),
            )
            .await
            .unwrap_or_else(|_| {
                Err(fault(
                    "NETWORK_ERROR",
                    "Cloud source did not answer the resume check",
                ))
            });
            let fresh = match inspect {
                Ok(p) => p,
                Err(e)
                    if matches!(
                        e.code.as_str(),
                        "AUTH_REQUIRED" | "SOURCE_UNAVAILABLE" | "NETWORK_ERROR"
                    ) || e.message == "HTTP 412" =>
                {
                    let _refresh = self.ticket_lock(id, "refresh", cancel).await?;
                    source = self
                        .renew_cloud_source(&probe, &source, cancel)
                        .await?
                        .ok_or(e)?;
                    probe.clone()
                }
                Err(e) => return Err(e),
            };
            crate::check_source(&probe, &fresh)?;
        }
        let direct = if provider == Provider::Pan123
            && checksum.is_none()
            && source
                .headers
                .keys()
                .all(|h| http::public_header(h) || h.eq_ignore_ascii_case("referer"))
        {
            Some(crate::handoff::HandoffFile {
                name: probe.name,
                size: probe.size,
                url: source.url,
                playlist: None,
                refresh: None,
                headers: source.headers,
            })
        } else {
            None
        };
        Ok(Ready {
            size: ticket.size,
            direct,
        })
    }
    async fn read_recovering(
        &self,
        id: &str,
        probe: &Probe,
        mut source: crate::model::Source,
        range: std::ops::Range<u64>,
        demand: &BlockDemand,
    ) -> Result<Vec<u8>, Fault> {
        let window = self.limits.get(id);
        let mut refreshed = false;
        let cancel = &demand.client;
        for attempt in 0..=3 {
            let permit = window.enter(&demand.client).await?;
            let result = tokio::select! {
                result = read_block(self, probe, &source, range.start, range.end, &demand.shutdown) => result,
                _ = demand.abandoned() => return Err(Fault::cancelled()),
            };
            window.record(
                result.as_ref().map_or(0, |v| v.len() as u64),
                result
                    .as_ref()
                    .is_err_and(|e| matches!(e.code.as_str(), "RATE_LIMITED" | "TEMPORARY_HTTP")),
            );
            drop(permit);
            let error = match result {
                Ok(data) => return Ok(data),
                Err(e) => e,
            };
            if attempt == 3 || cancel.is_cancelled() {
                return Err(error);
            }
            match error.code.as_str() {
                "AUTH_REQUIRED" | "SOURCE_UNAVAILABLE" | "SIGNATURE_EXPIRED" | "NETWORK_ERROR"
                    if !refreshed && (error.code != "NETWORK_ERROR" || attempt >= 1) =>
                {
                    let _refresh = self.ticket_lock(id, "refresh", cancel).await?;
                    source = self
                        .renew_cloud_source(probe, &source, cancel)
                        .await?
                        .ok_or(error)?;
                    refreshed = true;
                }
                "NETWORK_ERROR" | "RATE_LIMITED" | "TEMPORARY_HTTP" | "INCOMPLETE" => {
                    let delay = std::time::Duration::from_millis(300u64 << attempt);
                    tokio::select! {_=cancel.cancelled()=>return Err(Fault::cancelled()),_=tokio::time::sleep(delay)=>{}}
                }
                _ => return Err(error),
            }
        }
        unreachable!("last attempt always returns")
    }
    pub(crate) async fn renew_cloud_source(
        &self,
        probe: &Probe,
        previous: &crate::model::Source,
        cancel: &CancellationToken,
    ) -> Result<Option<crate::model::Source>, Fault> {
        let (_, current) = self.store.probe(&probe.id)?;
        if current.url != previous.url || current.headers != previous.headers {
            return Ok(Some(current));
        }
        let Some(next) = self.refreshed_cloud_source(&probe.id, cancel).await? else {
            return Ok(None);
        };
        let checked = self
            .store
            .optional_document::<Checksum>(&format!("cloud-checksum:{}", probe.id))?
            .is_some()
            || self.mega_key(probe)?.is_some();
        if !checked {
            crate::refresh::same_location(previous, &next)?;
            if probe.etag.is_none() {
                return Err(fault(
                    "SOURCE_UNVERIFIABLE",
                    "Refreshing this source requires a strong ETag or cloud checksum",
                ));
            }
        }
        let fresh = http::inspect(&self.client, &next, cancel).await?;
        crate::check_source(probe, &fresh)?;
        self.store
            .replace_sources(&[(probe.clone(), next.clone())], None)?;
        Ok(Some(next))
    }
    pub fn gopeed_status(&self, id: &str) -> Result<serde_json::Value, Fault> {
        let t = self.ticket(id)?;
        let c = self
            .store
            .optional_document::<Cache>(&format!("gopeed-blocks:{id}"))?
            .unwrap_or_default();
        Ok(
            serde_json::json!({"state":if c.failed{"integrity_failed"}else if c.complete{"complete"}else if t.save_pending{"save_uncertain"}else if t.probe.is_some(){"ready"}else{"listed"},
            "upstream":self.limits.get(id).status(),"cached_blocks":if c.released{0}else{c.blocks.len()},"size":t.size}),
        )
    }
    pub fn gopeed_size(&self, id: &str) -> Result<u64, Fault> {
        let t = self.ticket(id)?;
        if t.probe.is_none() {
            return Err(fault(
                "NOT_READY",
                "Cloud file must be started in Gopeed first",
            ));
        }
        Ok(t.size)
    }
    /// Return at most one aligned block's worth of bytes. A successful
    /// response covering the whole object requires every block to have been
    /// released, including the block that triggered whole-file verification.
    pub async fn gopeed_read(
        &self,
        id: &str,
        offset: u64,
        end: u64,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, Fault> {
        let demand = BlockDemand {
            client: cancel.child_token(),
            shutdown: cancel.clone(),
        };
        let _disconnect = demand.client.clone().drop_guard();
        let engine = self.clone();
        let id = id.to_owned();
        // Dropping the response drops the join handle and cancels client
        // demand. The worker owns the stripe through validation and commit,
        // so a reconnect can pick up the completed block without refetching.
        tokio::spawn(async move { engine.read_cloud_block(&id, offset, end, demand).await })
            .await
            .map_err(|_| fault("WORKER_FAILED", "Cloud block worker failed"))?
    }
    async fn read_cloud_block(
        &self,
        id: &str,
        offset: u64,
        end: u64,
        demand: BlockDemand,
    ) -> Result<Vec<u8>, Fault> {
        let cancel = &demand.client;
        if cancel.is_cancelled() {
            return Err(Fault::cancelled());
        }
        let t = self.ticket(id)?;
        let probe_id = t
            .probe
            .ok_or_else(|| fault("NOT_READY", "Start this cloud file first"))?;
        let size = t.size;
        if end > size || offset > end || (offset == end && size != 0) {
            return Err(fault("INVALID_RANGE", "Invalid local file range"));
        }
        let index = offset / BLOCK;
        let start = index * BLOCK;
        let stop = start.saturating_add(BLOCK).min(size);
        if !crate::safety::bridge_read_bounds(start, stop, offset, end, size) {
            return Err(fault("INVALID_RANGE", "Range outside the cloud block"));
        }
        let key = format!("gopeed-blocks:{id}");
        // One lock per stripe bounds upstream concurrency and coalesces
        // overlapping reads, including requests from another bridge process.
        let (probe, source) = self.store.probe(&probe_id)?;
        let lanes = if probe.content_type == super::baidu::TYPE {
            1
        } else {
            32
        };
        let _lane = self
            .ticket_lock(id, &format!("range-{}", index % lanes), cancel)
            .await?;
        let snapshot = self
            .store
            .optional_document::<Cache>(&key)?
            .unwrap_or_default();
        if snapshot.failed {
            return Err(integrity_error());
        }
        let mega = self.mega_key(&probe)?;
        let checksum = self
            .store
            .optional_document::<Checksum>(&format!("cloud-checksum:{probe_id}"))?;
        if size > BLOCK
            && mega.is_none()
            && checksum.is_none()
            && probe.etag.is_none()
            && probe.last_modified.is_none()
        {
            return Err(fault(
                "SOURCE_UNVERIFIABLE",
                "Cloud file has no validator or origin checksum",
            ));
        }
        let mut incoming = None;
        if snapshot.released || !snapshot.blocks.contains_key(&index) {
            let mut bytes = if size == 0 {
                Vec::new()
            } else {
                self.read_recovering(id, &probe, source, start..stop, &demand)
                    .await?
            };
            if let Some(key) = &mega {
                mega::decrypt(key, start, &mut bytes)?;
            }
            incoming = Some(bytes);
        }
        // Serialize only cache mutation and final verification. A snapshot
        // taken before network I/O is never used to publish a new bitmap.
        let commit = self.ticket_lock(id, "lock", &demand.shutdown).await?;
        let mut cache = self
            .store
            .optional_document::<Cache>(&key)?
            .unwrap_or_default();
        if cache.failed {
            return Err(integrity_error());
        }
        if cache.released {
            let block = incoming
                .ok_or_else(|| fault("CACHE_RELEASED", "Retry this range after cache release"))?;
            let digest: [u8; 32] = Sha256::digest(&block).into();
            if !cache.complete || cache.blocks.get(&index) != Some(&digest) {
                return Err(fault(
                    "SOURCE_CHANGED",
                    "Cloud block differs from the completed verified file",
                ));
            }
            return Ok(block[(offset - start) as usize..(end.min(stop) - start) as usize].to_vec());
        }
        let path = self.cache_dir(id)?.join("payload.part");
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true).write(true);
        if cache.blocks.is_empty() {
            opts.create(true);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&path).map_err(|e| Fault::io("bridge cache", e))?;
        if cache.blocks.is_empty() {
            file.set_len(size)
                .map_err(|e| Fault::io("bridge cache", e))?
        }
        if file
            .metadata()
            .map_err(|e| Fault::io("bridge cache", e))?
            .len()
            != size
        {
            return Err(fault(
                "PARTIAL_CHANGED",
                "Bridge cache size differs from the selected file",
            ));
        }
        if !cache.blocks.contains_key(&index) {
            let bytes = incoming
                .as_ref()
                .ok_or_else(|| fault("STATE_ERROR", "Block lost its checkpoint"))?;
            let digest: [u8; 32] = Sha256::digest(bytes).into();
            if stop > start {
                file.seek(SeekFrom::Start(start))
                    .and_then(|_| file.write_all(bytes))
                    .and_then(|_| file.sync_data())
                    .map_err(|e| Fault::io("bridge cache", e))?;
            }
            let total = size.div_ceil(BLOCK).max(1);
            let present = cache.blocks.len() as u64;
            let last = present.checked_add(1) == Some(total);
            // Move the commit lease into the worker. A client read timeout
            // during a long CRC/MAC pass must not lose the verification or
            // race a second writer. The next request sees the committed result.
            let store = self.store.clone();
            let finish = move || {
                let _lease = commit;
                let checked = (|| {
                    if last {
                        if let Some(key) = mega {
                            mega::verify(&path, key)?;
                        }
                        if let Some(sum) = checksum {
                            sum.verify(&path)?;
                        }
                    }
                    Ok::<(), Fault>(())
                })();
                if let Err(e) = checked {
                    if e.code == "INTEGRITY_ERROR" {
                        cache.failed = true;
                        store.put_document(&key, &cache)?;
                    }
                    return Err(e);
                }
                if !crate::safety::bridge_block_allowed(present, total, last && checked.is_ok()) {
                    return Err(fault("STATE_ERROR", "Invalid cloud cache transition"));
                }
                cache.complete = last;
                cache.blocks.insert(index, digest);
                store.put_document(&key, &cache)
            };
            if last {
                tokio::task::spawn_blocking(finish)
                    .await
                    .map_err(|_| fault("WORKER_FAILED", "Cloud verification worker failed"))??;
            } else {
                finish()?
            }
            return Ok(bytes[(offset - start) as usize..(end.min(stop) - start) as usize].to_vec());
        }
        let mut block = vec![0; (stop - start) as usize];
        file.seek(SeekFrom::Start(start))
            .and_then(|_| file.read_exact(&mut block))
            .map_err(|e| Fault::io("bridge cache", e))?;
        let digest: [u8; 32] = Sha256::digest(&block).into();
        if cache.blocks.get(&index) != Some(&digest) {
            return Err(fault("PARTIAL_CHANGED", "Local cloud cache block changed"));
        }
        Ok(block[(offset - start) as usize..(end.min(stop) - start) as usize].to_vec())
    }
}
fn integrity_error() -> Fault {
    fault(
        "INTEGRITY_ERROR",
        "Cloud integrity verification failed; partial bytes retained",
    )
}
async fn read_block(
    engine: &Engine,
    probe: &Probe,
    source: &crate::model::Source,
    start: u64,
    stop: u64,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, Fault> {
    let size = probe
        .size
        .ok_or_else(|| fault("SIZE_UNKNOWN", "Cloud size required"))?;
    if !crate::safety::bounded_range_allowed(start, stop, size, BLOCK) {
        return Err(fault("INVALID_RANGE", "Invalid upstream block range"));
    }
    let mut req = http::request(&engine.client, source)?
        .header("Range", format!("bytes={start}-{}", stop - 1));
    if let Some(tag) = probe.etag.as_ref().or(probe.last_modified.as_ref()) {
        req = req.header("If-Range", tag)
    }
    let mut r = tokio::select! {_=cancel.cancelled()=>return Err(Fault::cancelled()),r=req.send()=>r.map_err(|e|Fault::network("bridge",e))?};
    let mismatch = || {
        fault(
            "SOURCE_CHANGED",
            "Cloud Range response or validator differs from the bound source",
        )
    };
    if r.status().as_u16() == 206 {
        let range = r
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(mismatch)?;
        if http::parse_range(range)? != (start, stop - 1, size) {
            return Err(mismatch());
        }
    } else if r.status().as_u16() == 412 {
        return Err(fault(
            "SIGNATURE_EXPIRED",
            "Cloud server requires revalidation",
        ));
    } else if r.status().is_server_error() {
        return Err(fault(
            "TEMPORARY_HTTP",
            "Cloud server is temporarily unavailable",
        ));
    } else if !r.status().is_success() {
        return Err(http::status_error("bridge", r.status()));
    } else if r.status().as_u16() != 200 || start != 0 || stop != size {
        return Err(mismatch());
    }
    if r.headers()
        .get("content-encoding")
        .is_some_and(|v| v != "identity")
        || r.content_length().is_some_and(|n| n != stop - start)
    {
        return Err(mismatch());
    }
    for (h, v) in [
        ("etag", &probe.etag),
        ("last-modified", &probe.last_modified),
    ] {
        if v.as_ref()
            .is_some_and(|v| r.headers().get(h).and_then(|x| x.to_str().ok()) != Some(v.as_str()))
        {
            return Err(mismatch());
        }
    }
    let mut bytes = Vec::with_capacity((stop - start) as usize);
    loop {
        let chunk = tokio::select! {_=cancel.cancelled()=>return Err(Fault::cancelled()),r=r.chunk()=>r.map_err(|e|Fault::network("bridge",e))?};
        let Some(chunk) = chunk else { break };
        if chunk.len() > (stop - start) as usize - bytes.len() {
            return Err(mismatch());
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.len() as u64 != stop - start {
        return Err(fault("INCOMPLETE", "Cloud block ended early"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Source;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    fn prepared_ticket(engine: &Engine, source: &Source, size: u64) -> String {
        let probe = Probe {
            id: uuid::Uuid::new_v4().to_string(),
            name: "asset".into(),
            size: Some(size),
            range: true,
            content_type: String::new(),
            etag: Some("\"v1\"".into()),
            last_modified: None,
            entries: vec![],
            variants: vec![],
            preview: false,
        };
        engine.store.put_probe(&probe, source).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let ticket = Ticket {
            quark_account_id: None,
            group: "test".into(),
            share: ShareRequest {
                url: "https://pan.quark.cn/s/test".into(),
                password: String::new(),
                parent: "0".into(),
            },
            file_id: "f".into(),
            name: probe.name,
            size,
            read_key: "fixture".into(),
            save_pending: false,
            probe: Some(probe.id),
        };
        engine
            .store
            .put_document(&ticket_key(&id).unwrap(), &ticket)
            .unwrap();
        id
    }

    #[tokio::test]
    async fn disconnect_preserves_admitted_block_but_shutdown_cancels_it() {
        for shutdown in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let engine = Engine::open(home.path()).unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let source = Source::url(format!("http://{}/file", listener.local_addr().unwrap()));
            let id = prepared_ticket(&engine, &source, 4);
            let stop = CancellationToken::new();
            let local_request = {
                let (engine, id, stop) = (engine.clone(), id.clone(), stop.clone());
                tokio::spawn(async move { engine.gopeed_read(&id, 0, 4, &stop).await })
            };
            let timeout = std::time::Duration::from_secs(3);
            let (mut socket, _) = tokio::time::timeout(timeout, listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut buf = [0; 4096];
            assert!(socket.read(&mut buf).await.unwrap() > 0);
            socket.write_all(b"HTTP/1.1 206 Partial Content\r\nETag: \"v1\"\r\nContent-Range: bytes 0-3/4\r\nContent-Length: 4\r\nConnection: close\r\n\r\nab").await.unwrap();
            // Simulate the downstream HTTP body being dropped during a read.
            local_request.abort();
            assert!(local_request.await.unwrap_err().is_cancelled());
            if shutdown {
                stop.cancel();
                tokio::time::timeout(timeout, async {
                    while !engine.active_cloud_transfers().is_empty() {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
                assert_eq!(engine.gopeed_status(&id).unwrap()["cached_blocks"], 0);
            } else {
                socket.write_all(b"cd").await.unwrap();
                // No second accept. Retrying must reuse the original read.
                let bytes = tokio::time::timeout(timeout, engine.gopeed_read(&id, 1, 4, &stop))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(bytes, b"bcd");
                assert_eq!(engine.gopeed_status(&id).unwrap()["state"], "complete");
            }
        }
    }

    #[tokio::test]
    async fn disjoint_blocks_fetch_in_parallel_and_duplicates_coalesce() {
        let home = tempfile::tempdir().unwrap();
        let engine = Engine::open(home.path()).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let source = Source::url(format!("http://{}/file", listener.local_addr().unwrap()));
        let size = BLOCK + 1;
        let id = prepared_ticket(&engine, &source, size);
        let server = tokio::spawn(async move {
            let mut sockets = Vec::new();
            // Neither response starts until both disjoint requests arrive.
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                let request = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                let start = if request.contains("range: bytes=0-") {
                    0
                } else {
                    BLOCK
                };
                sockets.push((sock, start));
            }
            assert_ne!(sockets[0].1, sockets[1].1);
            for (mut sock, start) in sockets {
                let end = (start + BLOCK).min(size);
                sock.write_all(format!("HTTP/1.1 206 Partial Content\r\nETag: \"v1\"\r\nContent-Range: bytes {start}-{}/{size}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",end-1,end-start).as_bytes()).await.unwrap();
                sock.write_all(&vec![7; (end - start) as usize])
                    .await
                    .unwrap();
            }
        });
        let token = CancellationToken::new();
        let result = tokio::time::timeout(std::time::Duration::from_secs(6), async {
            tokio::try_join!(
                engine.gopeed_read(&id, 0, 1, &token),
                engine.gopeed_read(&id, 1, 2, &token),
                engine.gopeed_read(&id, BLOCK, size, &token)
            )
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result, (vec![7], vec![7], vec![7]));
        server.await.unwrap();
        assert_eq!(engine.gopeed_status(&id).unwrap()["state"], "complete");
    }
    #[tokio::test]
    async fn last_missing_block_fails_closed_and_restart_preserves_verified_state() {
        for corrupt in [false, true] {
            let home = tempfile::tempdir().unwrap();
            let engine = Engine::open(home.path()).unwrap();
            let id = uuid::Uuid::new_v4().to_string();
            let size = BLOCK + 3;
            let data = vec![0x5au8; size as usize];
            let expected = format!("{:x}", md5::Md5::digest(&data));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let source = Source::url(format!("http://{}/fixture", listener.local_addr().unwrap()));
            let fixture = tokio::spawn(async move {
                for (a, b) in if corrupt {
                    vec![(BLOCK, size), (0, BLOCK)]
                } else {
                    vec![(BLOCK, size), (0, BLOCK), (BLOCK, size)]
                } {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut buf = Vec::new();
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        let mut chunk = [0; 1024];
                        let n = socket.read(&mut chunk).await.unwrap();
                        assert!(n > 0);
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    assert!(
                        String::from_utf8(buf)
                            .unwrap()
                            .to_lowercase()
                            .contains(&format!("range: bytes={a}-{}\r\n", b - 1))
                    );
                    let headers = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {a}-{}/{size}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        b - 1,
                        b - a
                    );
                    socket.write_all(headers.as_bytes()).await.unwrap();
                    let mut bytes = data[a as usize..b as usize].to_vec();
                    if corrupt && a == 0 {
                        bytes[0] ^= 1
                    }
                    socket.write_all(&bytes).await.unwrap();
                }
            });
            let probe = Probe {
                id: uuid::Uuid::new_v4().to_string(),
                name: "fixture.bin".into(),
                size: Some(size),
                range: true,
                content_type: "application/octet-stream".into(),
                etag: None,
                last_modified: None,
                variants: vec![],
                entries: vec![],
                preview: false,
            };
            engine.store.put_probe(&probe, &source).unwrap();
            engine
                .store
                .put_document(
                    &format!("cloud-checksum:{}", probe.id),
                    &serde_json::json!({"md5":expected}),
                )
                .unwrap();
            let ticket = Ticket {
                quark_account_id: None,
                group: "group".into(),
                share: ShareRequest {
                    url: "https://www.123pan.com/s/fixture".into(),
                    parent: "0".into(),
                    password: String::new(),
                },
                file_id: "7".into(),
                name: probe.name,
                size,
                save_pending: false,
                probe: Some(probe.id),
                read_key: "fixture-only".into(),
            };
            engine
                .store
                .put_document(&ticket_key(&id).unwrap(), &ticket)
                .unwrap();
            let cancel = CancellationToken::new();
            assert!(!engine.gopeed_can_read(&id, "wrong"));
            assert_eq!(
                engine.gopeed_read(&id, BLOCK, size, &cancel).await.unwrap(),
                [0x5a; 3]
            );
            assert_ne!(engine.gopeed_status(&id).unwrap()["state"], "complete");
            drop(engine);
            let engine = Engine::open(home.path()).unwrap();
            let last = engine.gopeed_read(&id, 0, 1, &cancel).await;
            if corrupt {
                assert_eq!(last.unwrap_err().code, "INTEGRITY_ERROR");
                assert_eq!(
                    engine.gopeed_status(&id).unwrap()["state"],
                    "integrity_failed"
                );
                assert!(engine.gopeed_read(&id, BLOCK, size, &cancel).await.is_err());
            } else {
                assert_eq!(last.unwrap(), [0x5a]);
                assert_eq!(engine.gopeed_status(&id).unwrap()["state"], "complete");
                engine.gopeed_release(&id, &cancel).await.unwrap();
                assert!(!engine.cache_dir(&id).unwrap().join("payload.part").exists());
                assert_eq!(
                    engine.gopeed_read(&id, BLOCK, size, &cancel).await.unwrap(),
                    [0x5a; 3]
                );
            }
            fixture.await.unwrap();
        }
    }
}
