//! One Rust state owner and native transfer engine. No Go/Python business modules,
//! model calls or autonomous agent loop. Frontends compose these public operations.
pub mod api;
pub mod auth;
pub mod batch;
pub mod browser;
mod collection;
mod danmaku;
mod discover;
pub mod events;
pub mod handoff;
mod hls;
mod http;
pub mod jobs;
pub mod media;
mod media_task;
pub mod model;
pub mod pan;
pub mod passport;
pub mod planning;
pub mod preview;
mod process;
pub mod progress;
mod refresh;
mod safety;
pub use safety::package_allowed;
pub mod sites;
mod store;
mod torrent;
mod transfer;
pub mod video;
mod workspace;

use model::{Artifact, Fault, Options, Probe, Segment, Source, Status, Task};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::{
    fs::{self, OpenOptions},
    io::AsyncReadExt,
};
use tokio_util::sync::CancellationToken;
pub use torrent::TorrentConfig;

#[derive(Clone)]
pub struct Engine {
    limits: pan::concurrency::Limits,
    quark_selector: store::quark_accounts::Selector,
    store: store::Store,
    client: http::Client,
    tools: media::Tools,
    torrent: torrent::TorrentConfig,
}
impl Engine {
    pub fn open(home: impl AsRef<Path>) -> Result<Self, Fault> {
        Self::open_with_tools(home.as_ref(), media::Tools::for_home(home.as_ref()))
    }
    pub fn open_with_tools(home: impl AsRef<Path>, tools: media::Tools) -> Result<Self, Fault> {
        Ok(Self {
            limits: Default::default(),
            quark_selector: Default::default(),
            store: store::Store::open(home.as_ref())?,
            client: http::client()?,
            tools,
            torrent: torrent::TorrentConfig::default(),
        })
    }
    /// Override BitTorrent networking (for example, loopback-only tests).
    pub fn with_torrent_config(mut self, config: TorrentConfig) -> Self {
        self.torrent = config;
        self
    }
    pub async fn probe(&self, source: Source, cancel: CancellationToken) -> Result<Probe, Fault> {
        // New immutable metadata records do not mutate active transfer state.
        self.inspect(&source, &cancel).await
    }
    async fn inspect(&self, source: &Source, cancel: &CancellationToken) -> Result<Probe, Fault> {
        if let Some(input) = torrent::recognize(&source.url) {
            let probe = self.inspect_torrent(input, source, cancel).await?;
            self.store.put_probe(&probe, source)?;
            return Ok(probe);
        }
        if let Some(probe) = self.inspect_cloud(source, cancel).await? {
            return Ok(probe);
        }
        if let Some(site) = sites::classify(&source.url)? {
            return self.inspect_site(site, source, cancel).await;
        }
        match self.bili_collection(source, cancel).await {
            Ok(Some(probe)) => return Ok(probe),
            Err(e) if matches!(e.code.as_str(), "AUTH_REQUIRED" | "CANCELLED") => return Err(e),
            _ => {}
        }
        let probe = match http::inspect(&self.client, source, cancel).await {
            Ok(probe) if probe.content_type.starts_with(torrent::CONTENT_TYPE) => {
                self.inspect_torrent(torrent::Input::Remote, source, cancel)
                    .await?
            }
            Ok(probe) => probe,
            Err(fault) if fault.code == "NEEDS_EXTRACTOR" => {
                let (probe, recipe) =
                    media::inspect(self, source, cancel)
                        .await
                        .map_err(|mut error| {
                            if error.code == "DEPENDENCY_MISSING" {
                                error.code = "NEEDS_EXTRACTOR".into();
                            }
                            error.attempts.push(model::Attempt {
                                component: "native-http".into(),
                                outcome: fault.message.clone(),
                            });
                            error
                        })?;
                self.store
                    .put_document(&format!("media:{}", probe.id), &recipe)?;
                probe
            }
            Err(fault) => return Err(fault),
        };
        self.store.put_probe(&probe, source)?;
        Ok(probe)
    }
    /// Convenience tool: all common native-HTTP business steps in one call.
    pub async fn download(
        &self,
        source: Source,
        options: Options,
        cancel: CancellationToken,
    ) -> Result<Task, Fault> {
        options.validate()?;
        let _guard = self.store.lock()?;
        let probe = self.inspect(&source, &cancel).await?;
        let (_, source) = self.store.probe(&probe.id)?;
        self.start(probe, source, options, cancel).await
    }
    /// Consume a saved probe, e.g. one selected by an external script.
    pub async fn download_probe(
        &self,
        id: &str,
        options: Options,
        cancel: CancellationToken,
    ) -> Result<Task, Fault> {
        options.validate()?;
        let _guard = self.store.lock()?;
        let (probe, source) = self.store.probe(id)?;
        if probe.variants.is_empty() && probe.entries.is_empty() {
            let fresh = http::inspect(&self.client, &source, &cancel).await?;
            // No task or retained bytes exist yet. Range support is a server
            // capability, not content identity; the actual transfer still
            // validates every partial response (and any fresh whole-file 200).
            check_source_identity(&probe, &fresh)?;
        }
        self.start(probe, source, options, cancel).await
    }
    async fn start(
        &self,
        probe: Probe,
        source: Source,
        options: Options,
        cancel: CancellationToken,
    ) -> Result<Task, Fault> {
        if probe.content_type == "application/x-dl-collection" {
            return Err(with_probe(
                Fault::new(
                    "SELECTION_REQUIRED",
                    "policy",
                    "Collection requires explicit expansion and selection",
                ),
                &probe,
            ));
        }
        if !probe.variants.is_empty() {
            return self.start_media(probe, options, cancel).await;
        }
        if probe.content_type == torrent::CONTENT_TYPE {
            let task = self.prepare_torrent(&probe, options).await?;
            return self.run_torrent(task, cancel).await;
        }
        let task = self.prepare(&probe, options).await?;
        self.run(task, probe, source, cancel, false).await
    }
    async fn prepare(&self, probe: &Probe, options: Options) -> Result<Task, Fault> {
        if probe.size.is_some_and(|size| size > options.max_bytes) {
            return Err(with_probe(
                Fault::new(
                    "BUDGET_EXCEEDED",
                    "policy",
                    "Source is larger than the byte budget",
                ),
                probe,
            ));
        }
        if probe.size.is_none() && !options.allow_unknown {
            return Err(with_probe(
                Fault::new(
                    "SIZE_UNKNOWN",
                    "policy",
                    "Explicitly allow unknown sizes to download under a runtime limit",
                ),
                probe,
            ));
        }
        let output = std::path::absolute(&options.output).map_err(|e| Fault::io("prepare", e))?;
        fs::create_dir_all(&output)
            .await
            .map_err(|e| Fault::io("prepare", e))?;
        let path = output.join(&probe.name);
        if fs::symlink_metadata(&path).await.is_ok() {
            return Err(with_probe(
                Fault::new(
                    "OUTPUT_EXISTS",
                    "prepare",
                    "Destination already exists; use another output directory",
                ),
                probe,
            ));
        }
        let task = Task {
            id: uuid::Uuid::new_v4().to_string(),
            probe_id: probe.id.clone(),
            status: Status::Queued,
            path,
            options,
            artifacts: vec![],
            last_error: None,
            variant: None,
            children: vec![],
            input_count: None,
        };
        let segments = split(
            probe.size,
            if probe.range && probe.content_type != pan::baidu::TYPE {
                task.options.connections
            } else {
                1
            },
        );
        self.store.create_task(&task, &segments)?;
        Ok(task)
    }
    pub async fn expand(
        &self,
        id: &str,
        entry: &str,
        cancel: CancellationToken,
    ) -> Result<Probe, Fault> {
        if let Some(probe) = self.expand_cloud(id, entry, &cancel).await? {
            return Ok(probe);
        }
        let recipe: media::Recipe = self.store.document(&format!("media:{id}"))?;
        let source = recipe.entries.get(entry).ok_or_else(|| {
            Fault::new(
                "NOT_FOUND",
                "expand",
                "Entry is not present in this collection",
            )
        })?;
        self.inspect(source, &cancel).await
    }
    pub fn saved_probe(&self, id: &str) -> Result<Probe, Fault> {
        self.store.probe(id).map(|(probe, _)| probe)
    }
    pub fn tasks(&self) -> Result<Vec<Task>, Fault> {
        self.store.tasks()
    }
    pub fn task(&self, id: &str) -> Result<Task, Fault> {
        self.store.task(id)
    }
    pub async fn resume(&self, id: &str, cancel: CancellationToken) -> Result<Task, Fault> {
        let _guard = self.store.lock()?;
        let task = self.store.task(id)?;
        if task.variant.is_some() && !matches!(task.status, Status::Completed) {
            return self.resume_media(task, cancel).await;
        }
        if self.is_torrent(&task)? {
            return self.run_torrent(task, cancel).await;
        }
        self.resume_native(task, cancel).await
    }
    async fn resume_native(&self, task: Task, cancel: CancellationToken) -> Result<Task, Fault> {
        let id = task.id.clone();
        let probe = task.probe_id.clone();
        self.resume_native_inner(task, cancel)
            .await
            .map_err(|mut fault| {
                fault.task_id.get_or_insert(id);
                fault.probe_id.get_or_insert(probe);
                fault
            })
    }
    async fn resume_native_inner(
        &self,
        task: Task,
        cancel: CancellationToken,
    ) -> Result<Task, Fault> {
        if matches!(task.status, Status::Completed) {
            verify_artifacts(&task).await?;
            return Ok(task);
        }
        let (probe, source) = self.store.probe(&task.probe_id)?;
        if task.options.max_bytes == 0
            || probe.size.is_some_and(|size| size > task.options.max_bytes)
        {
            let mut fault = with_probe(
                Fault::new(
                    "BUDGET_EXCEEDED",
                    "resume",
                    "Saved source exceeds the remaining budget",
                ),
                &probe,
            );
            fault.task_id = Some(task.id);
            return Err(fault);
        }
        if matches!(task.status, Status::Finalizing) {
            return self.finalize(task).await;
        }
        let mut source = source;
        let fresh = match http::inspect(&self.client, &source, &cancel).await {
            Ok(fresh) => fresh,
            Err(e) if matches!(e.code.as_str(), "AUTH_REQUIRED" | "SOURCE_UNAVAILABLE") => {
                source = self
                    .renew_cloud_source(&probe, &source, &cancel)
                    .await?
                    .ok_or(e)?;
                probe.clone()
            }
            Err(e) => return Err(e),
        };
        if self
            .store
            .segments(&task.id)?
            .iter()
            .any(|segment| segment.done > 0)
        {
            check_source(&probe, &fresh)?;
        } else {
            // A freshly bound plan (or a failure before any bytes were written)
            // has no retained content to put at risk. Keep its original layout;
            // the payload response must still match every selected byte range.
            check_source_identity(&probe, &fresh)?;
        }
        self.run(task, probe, source, cancel, true).await
    }
    async fn run(
        &self,
        mut task: Task,
        probe: Probe,
        source: Source,
        cancel: CancellationToken,
        resume: bool,
    ) -> Result<Task, Fault> {
        let result = self
            .transfer(&mut task, probe, source, cancel, resume)
            .await;
        match result {
            Ok(()) => self.finalize(task).await,
            Err(mut fault) => {
                task.status = if fault.code == "CANCELLED" {
                    Status::Paused
                } else {
                    Status::Failed
                };
                task.last_error = Some(fault.code.clone());
                self.store.save_task(&task)?;
                fault.task_id = Some(task.id);
                fault.probe_id = Some(task.probe_id);
                Err(fault)
            }
        }
    }
    async fn transfer(
        &self,
        task: &mut Task,
        probe: Probe,
        source: Source,
        cancel: CancellationToken,
        resume: bool,
    ) -> Result<(), Fault> {
        let partial = partial_path(task);
        let mut segments = self.store.segments(&task.id)?;
        let exists = fs::symlink_metadata(&partial).await;
        if exists.as_ref().is_ok_and(|m| !m.is_file()) {
            return Err(Fault::new(
                "UNSAFE_PATH",
                "prepare",
                "Partial file is not a regular file",
            ));
        }
        let mut open = OpenOptions::new();
        open.read(true).write(true);
        #[cfg(unix)]
        open.mode(0o600);
        if exists.is_err() {
            if resume && segments.iter().any(|s| s.done > 0) {
                return Err(Fault::new(
                    "PARTIAL_MISSING",
                    "prepare",
                    "Checkpointed file is missing",
                ));
            }
            open.create_new(true);
        }
        let file = open
            .open(&partial)
            .await
            .map_err(|e| Fault::io("prepare", e))?;
        let can_resume = probe.range && (probe.etag.is_some() || probe.last_modified.is_some());
        if !can_resume || !resume {
            file.set_len(0).await.map_err(|e| Fault::io("prepare", e))?;
            for segment in &mut segments {
                segment.done = 0;
                self.store.checkpoint(&task.id, segment)?;
            }
        } else {
            let length = file
                .metadata()
                .await
                .map_err(|e| Fault::io("prepare", e))?
                .len();
            if segments
                .iter()
                .any(|s| s.done > 0 && s.start + s.done > length)
            {
                return Err(Fault::new(
                    "PARTIAL_CHANGED",
                    "prepare",
                    "Partial file is shorter than its checkpoints",
                ));
            }
        }
        if let Some(size) = probe.size {
            file.set_len(size)
                .await
                .map_err(|e| Fault::io("prepare", e))?;
        }
        file.sync_all().await.map_err(|e| Fault::io("prepare", e))?;
        drop(file);
        task.status = Status::Downloading;
        task.last_error = None;
        self.store.save_task(task)?;
        transfer::Transfer {
            client: self.client.clone(),
            store: self.store.clone(),
            task_id: task.id.clone(),
            mega_key: self.mega_key(&probe)?,
            source,
            probe,
            partial,
            max_bytes: task.options.max_bytes,
            cancel: cancel.child_token(),
        }
        .run(segments)
        .await?;
        task.status = Status::Finalizing;
        self.store.save_task(task)?;
        Ok(())
    }
    async fn finalize(&self, task: Task) -> Result<Task, Fault> {
        let id = task.id.clone();
        let probe_id = task.probe_id.clone();
        self.publish(task).await.map_err(|mut fault| {
            fault.task_id = Some(id);
            fault.probe_id = Some(probe_id);
            fault
        })
    }
    fn mega_key(&self, probe: &Probe) -> Result<Option<[u8; 32]>, Fault> {
        (probe.content_type == pan::mega::TYPE)
            .then(|| self.store.document(&format!("mega:{}", probe.id)))
            .transpose()
    }
    async fn publish(&self, mut task: Task) -> Result<Task, Fault> {
        let partial = partial_path(&task);
        let (size, digest) = hash(&partial).await?;
        if size > task.options.max_bytes {
            return Err(Fault::new(
                "BUDGET_EXCEEDED",
                "verify",
                "Completed file exceeds budget",
            ));
        }
        let (probe, _) = self.store.probe(&task.probe_id)?;
        let verification = if let Some(key) = self.mega_key(&probe)? {
            let path = partial.clone();
            tokio::task::spawn_blocking(move || pan::mega::verify(&path, key))
                .await
                .map_err(|_| {
                    Fault::new("WORKER_FAILED", "verify", "MEGA verification worker failed")
                })??;
            "mega-mac; local-sha256"
        } else if let Some(checksum) = self
            .store
            .optional_document::<pan::checksum::Checksum>(&format!("cloud-checksum:{}", probe.id))?
        {
            let path = partial.clone();
            tokio::task::spawn_blocking(move || checksum.verify(&path))
                .await
                .map_err(|_| Fault::new("WORKER_FAILED", "verify", "Checksum worker failed"))??
        } else {
            "local-sha256; no origin checksum supplied"
        };
        let artifact = Artifact {
            path: task.path.clone(),
            size,
            sha256: digest.clone(),
            verification: verification.into(),
        };
        // Persist expected artifact before publishing. A crash after linking can
        // be recovered only if final output still matches these bytes.
        task.artifacts = vec![artifact];
        task.status = Status::Finalizing;
        self.store.save_task(&task)?;
        match fs::hard_link(&partial, &task.path).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let (actual_size, actual_hash) = hash(&task.path).await?;
                if actual_size != size || actual_hash != digest {
                    return Err(Fault::new(
                        "OUTPUT_EXISTS",
                        "finalize",
                        "Another file occupies the destination; it was not overwritten",
                    ));
                }
            }
            Err(e) => return Err(Fault::io("finalize", e)),
        }
        // Persist the new directory entry before committing completed state.
        #[cfg(unix)]
        if let Some(parent) = task.path.parent() {
            std::fs::File::open(parent)
                .and_then(|directory| directory.sync_all())
                .map_err(|e| Fault::io("finalize", e))?;
        }
        task.status = Status::Completed;
        task.last_error = None;
        self.store.save_task(&task)?;
        // The output and completed state are durable before our staging name is removed.
        let _ = fs::remove_file(partial).await;
        Ok(task)
    }
}
/// Recheck every completed artifact against its recorded size and SHA-256.
async fn verify_artifacts(task: &Task) -> Result<(), Fault> {
    for artifact in &task.artifacts {
        let (size, digest) = hash(&artifact.path).await?;
        if size != artifact.size || digest != artifact.sha256 {
            return Err(Fault::new(
                "ARTIFACT_CHANGED",
                "verify",
                "Completed output has changed",
            ));
        }
    }
    Ok(())
}
impl Engine {
    fn is_torrent(&self, task: &Task) -> Result<bool, Fault> {
        Ok(task.variant.is_none()
            && self.store.probe(&task.probe_id)?.0.content_type == torrent::CONTENT_TYPE)
    }
}
fn with_probe(mut fault: Fault, probe: &Probe) -> Fault {
    fault.probe_id = Some(probe.id.clone());
    fault
}
fn partial_path(task: &Task) -> PathBuf {
    task.path.with_file_name(format!(".dl-{}.part", task.id))
}
fn check_source(old: &Probe, fresh: &Probe) -> Result<(), Fault> {
    if old.range != fresh.range {
        return Err(Fault::new(
            "SOURCE_CHANGED",
            "resume",
            "Range capability changed; retained bytes were not discarded",
        ));
    }
    check_source_identity(old, fresh)
}
fn check_source_identity(old: &Probe, fresh: &Probe) -> Result<(), Fault> {
    if old.size != fresh.size || old.etag != fresh.etag || old.last_modified != fresh.last_modified
    {
        return Err(Fault::new(
            "SOURCE_CHANGED",
            "resume",
            "Source metadata/validator changed; create a new task rather than append incompatible bytes",
        ));
    }
    Ok(())
}
fn split(size: Option<u64>, connections: usize) -> Vec<Segment> {
    let Some(size) = size else {
        return vec![Segment {
            index: 0,
            start: 0,
            end: None,
            done: 0,
        }];
    };
    let count = connections.min((size / (1 << 20)).max(1) as usize).max(1);
    let chunk = size.div_ceil(count as u64);
    (0..count)
        .map(|index| {
            let start = index as u64 * chunk;
            Segment {
                index,
                start,
                end: Some((start + chunk).min(size)),
                done: 0,
            }
        })
        .collect()
}
async fn hash(path: &Path) -> Result<(u64, String), Fault> {
    if !fs::symlink_metadata(path)
        .await
        .map_err(|e| Fault::io("verify", e))?
        .is_file()
    {
        return Err(Fault::new(
            "UNSAFE_PATH",
            "verify",
            "Artifact is not a regular file",
        ));
    }
    let mut file = fs::File::open(path)
        .await
        .map_err(|e| Fault::io("verify", e))?;
    let mut buffer = vec![0; 1 << 20];
    let mut hasher = Sha256::new();
    let mut size = 0;
    loop {
        let n = file
            .read(&mut buffer)
            .await
            .map_err(|e| Fault::io("verify", e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
        size += n as u64;
    }
    Ok((size, format!("{:x}", hasher.finalize())))
}
pub fn capabilities() -> serde_json::Value {
    serde_json::json!({
     "implementation":"rust-native", "schema_version":model::SCHEMA_VERSION,
     "operations":api::describe()["operations"].as_object().map(|ops|ops.keys().cloned().collect::<Vec<_>>()).unwrap_or_default(),
     "native":["http","https","parallel_ranges","sqlite_checkpoints","source_validators","sha256","structured_errors","finite_unencrypted_hls","explicit_verified_source_refresh","durable_jobs","explicit_worker","event_journal","bittorrent"],
     "external_processes_required":[],
     "bittorrent":{"library":"librqbit 9.1.0","sources":["magnet","http_torrent_file","local_torrent_file"],"file_selection":"options.files","piece_verification":"sha1_by_librqbit","dht":true,"trackers":true,"inbound_listener":false,"seed_after_completion":false,"docs":"docs/torrent.md"},
     "gopeed":{"bridge":"dl gopeed setup","version":"2.0","extension":"gopeed/dl-bridge","media":["http","public_hls","galleries","youtube_playlist","bilibili_favorites","bilibili_parts","danmaku_ass","clip","page_discovery"],"private_cloud_concurrency":{"auto":[1,16],"fixed":[1,16],"baidu":1},"paste_size_cap":null,"personal_drive":["quark","baidu","123"],"cloud_shares":["baidu","quark","123","mega"],"cloud_browse":"Gopeed file selection tree","login":"local QR viewer or isolated browser","cloud_verification":"before releasing the last missing block","magnet":"native Gopeed","docs":"docs/gopeed.md"},
     "optional":{"yt-dlp":"metadata, bounded collections and direct HTTP media tracks","ffmpeg":"stream-copy merge; no re-encoding"},
     "not_yet_connected":["DASH, encrypted/byterange/live HLS","Telegram login/MTProto (private chats, documents, large media)","BitTorrent seeding/inbound peers","DASH fragments, account-wide MEGA browsing and resume of dynamically muxed playlist streams"],
     "cloud_drives":{"providers":["baidu","quark","123","mega"],"directory_listing":true,"file_selection":"pan.download","quark_retained_copy_requires_consent":true,"mega_verification":"mandatory MAC","docs":"docs/cloud.md"},
     "site_adapters":{
        "instagram":{"backend":"native","media":["photo","video","carousel"],"login":"scoped_browser","verification_scope":"one public carousel via Gopeed"},
        "x":{"backend":"native public embed; optional gallery-dl fallback","media":["photo","video","gallery"],"verification_scope":"one public multi-photo post via Gopeed"},
        "douyin":{"backend":"native","state":"experimental","media":["video","gallery","live_photo","music"],"anonymous_first":true,"download_verified":true,"verified_media":["video"],"verification_scope":"one work, anonymous mobile and anonymous-guest desktop formats"},
        "xiaohongshu":{"backend":"native","state":"experimental","media":["video","gallery","live_photo"],"full_share_parameters":true,"download_verified":true,"verified_media":["video","gallery"],"verification_scope":"one video, one image note, three of nine images in another note"},
        "telegram":{"backend":"native","state":"experimental","media":["photo","video","album"],"account":"none","public_posts_only":true,"download_verified":true,"verified_media":["photo","video","album"],"verification_scope":"public posts of @telegram and @durov, 2026-12-09","docs":"docs/sites.md"},
        "wechat":{"backend":"native","state":"experimental","media":["unencrypted_video"],"account":"yuanbao","download_verified":true,"verified_media":["unencrypted_video"],"verification_scope":"one authorized sample, explicit and default-balanced flows"}
     },
     "site_verification":{"date":"2026-12-09","scope":"sample_only","results":"docs/native-site-results.json"},
     "accounts":{"storage":"private_sqlite","scope":"provider_domains","login":"terminal_qr","browser_fallback":"isolated_chromium","embedded_qr":true,"direct_qr":["baidu","quark","123","bilibili"],"chromium_qr":["douyin","xiaohongshu","wechat"],"browser_only":["x","instagram","youtube"],"status_validates_remote_login":false},
     "agent":false,"default_max_bytes":model::DEFAULT_BUDGET,
     "formal_checks":{"scope":["u64_transfer_guards"],"whole_program_proof":false,"docs":"docs/formal-checks.md"},
     "preview":{"formats":["png","jpeg","gif","webp"],"max_encoded_bytes":8388608,"max_dimension":8192},
     "docs":["docs/rust-core.md"]
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partitions_cover_file() {
        for n in [0, 1, 100, 4 << 20, (4 << 20) + 3] {
            let parts = split(Some(n), 8);
            let mut end = 0;
            for p in &parts {
                assert_eq!(p.start, end);
                end = p.end.unwrap();
            }
            assert_eq!(end, n);
        }
    }
}
