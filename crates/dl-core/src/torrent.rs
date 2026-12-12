//! BitTorrent through the embedded librqbit library, bound to the one Rust
//! task/state owner.
//!
//! Invariants (see docs/torrent.md):
//! - Source identity is the info hash inside the saved metainfo, so a resumed
//!   task can never mix bytes of another torrent. Magnets/tracker URLs can carry
//!   private passkeys and stay in private state, never in public probes.
//! - Retained bytes count only after librqbit verified the piece SHA-1. On
//!   restart librqbit re-hashes the task-owned staging files before reuse.
//! - Payload is written only inside a task-owned staging directory. Torrent
//!   paths with empty, `.`/`..` or separator components are refused before any
//!   session starts. Final files are hard-link published without overwrite.
//! - The selected byte total is known from metainfo and checked against the
//!   budget before transfer. Uploading to peers happens only while this
//!   process downloads; there is no seeding after completion and no listener.
use crate::{
    Engine, http,
    model::{Artifact, Entry, Fault, Probe, Segment, Source, Status, Task},
};
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, Session, SessionOptions,
};
use serde::{Deserialize, Serialize};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::fs;
use tokio_util::sync::CancellationToken;

pub const CONTENT_TYPE: &str = "application/x-bittorrent";
const METAINFO_LIMIT: usize = 16 << 20;

/// Network behaviour of torrent sessions. Defaults use public DHT and the
/// torrent's trackers; tests use explicit loopback peers only.
#[derive(Clone, Debug)]
pub struct TorrentConfig {
    pub dht: bool,
    pub trackers: bool,
    /// How long a magnet may wait for some peer to supply metadata.
    pub metadata_timeout: Duration,
    /// A transfer with no verified progress for this long pauses with
    /// `NO_PEERS`; verified pieces are retained for `resume`.
    pub stall_timeout: Duration,
}
impl Default for TorrentConfig {
    fn default() -> Self {
        Self {
            dht: true,
            trackers: true,
            metadata_timeout: Duration::from_secs(180),
            stall_timeout: Duration::from_secs(600),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Input {
    Magnet,
    Remote,
    Local(PathBuf),
}

/// Recognize torrent sources by form, before site/HTTP classification.
pub(crate) fn recognize(url: &str) -> Option<Input> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("magnet:?") {
        return Some(Input::Magnet);
    }
    let parsed = reqwest::Url::parse(trimmed).ok()?;
    let torrent_path = parsed.path().to_ascii_lowercase().ends_with(".torrent");
    match parsed.scheme() {
        "file" if torrent_path => parsed.to_file_path().ok().map(Input::Local),
        "http" | "https" if torrent_path => Some(Input::Remote),
        _ => None,
    }
}

/// Private per-probe record. Never returned through the public API.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Recipe {
    /// Hex of the complete bencoded metainfo (info hash is derived from it).
    metainfo: String,
    info_hash: String,
    /// Explicit peers from magnet `x.pe` parameters.
    peers: Vec<SocketAddr>,
    single: bool,
    files: Vec<TorrentFile>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct TorrentFile {
    index: usize,
    /// Components exactly as librqbit writes them under the staging folder.
    raw: Vec<String>,
    /// Sanitized components used for the published path.
    safe: Vec<String>,
    len: u64,
}

fn fault(code: &str, message: impl AsRef<str>) -> Fault {
    let mut error = Fault::new(code, "torrent", message.as_ref());
    error.docs_refs.push("docs/torrent.md".into());
    error
}
fn library_fault(code: &str, message: &str, error: anyhow::Error) -> Fault {
    // librqbit errors can quote tracker URLs; keep only a short redacted cause.
    let cause = crate::process::diagnostic(error.to_string().as_bytes(), &[]);
    fault(code, message).cause(cause)
}

/// `x.pe=host:port` peer hints from a magnet (BEP 9). Hostnames are skipped:
/// resolving them would be an extra, unrequested network lookup.
fn magnet_peers(magnet: &str) -> Vec<SocketAddr> {
    let query = magnet.split_once('?').map_or("", |(_, q)| q);
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .filter(|(key, _)| key.eq_ignore_ascii_case("x.pe"))
        .filter_map(|(_, value)| {
            let value = value.replace("%3A", ":").replace("%3a", ":");
            let value = value.replace("%5B", "[").replace("%5D", "]");
            value.parse().ok()
        })
        .take(64)
        .collect()
}

fn safe_component(raw: &str) -> Result<String, Fault> {
    if raw.is_empty()
        || raw == "."
        || raw == ".."
        || raw.contains(['/', '\\', '\0'])
        || raw.chars().any(char::is_control)
    {
        return Err(fault(
            "UNSAFE_PATH",
            "Torrent contains an unsafe file path component; nothing was written",
        ));
    }
    http::safe_name(raw)
}

fn session_options(
    config: &TorrentConfig,
    network: bool,
    cancel: CancellationToken,
) -> SessionOptions {
    SessionOptions {
        dht: (network && config.dht).then_some(DhtSessionConfig {
            bootstrap_addrs: None,
            port: None,
            persistence: None,
        }),
        disable_trackers: !(network && config.trackers),
        // No inbound listener, UPnP, LAN multicast or session files outside DL_HOME.
        listen: None,
        disable_local_service_discovery: true,
        persistence: None,
        fastresume: false,
        cancellation_token: Some(cancel),
        ..Default::default()
    }
}

async fn session(
    config: &TorrentConfig,
    folder: &Path,
    network: bool,
    cancel: CancellationToken,
) -> Result<Arc<Session>, Fault> {
    Session::new_with_opts(
        folder.to_path_buf(),
        session_options(config, network, cancel),
    )
    .await
    .map_err(|e| library_fault("TORRENT_ERROR", "Could not start BitTorrent session", e))
}

impl Engine {
    pub(crate) async fn inspect_torrent(
        &self,
        input: Input,
        source: &Source,
        cancel: &CancellationToken,
    ) -> Result<Probe, Fault> {
        let (bytes, peers) = match input {
            Input::Magnet => (None, magnet_peers(&source.url)),
            Input::Remote => (Some(self.fetch_metainfo(source, cancel).await?), vec![]),
            Input::Local(path) => (Some(read_local(&path).await?), vec![]),
        };
        self.torrent_probe(source, bytes, peers, cancel).await
    }

    pub(crate) async fn fetch_metainfo(
        &self,
        source: &Source,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, Fault> {
        let mut response = tokio::select! {
            _ = cancel.cancelled() => return Err(Fault::cancelled()),
            response = http::request(&self.client, source)?.send() =>
                response.map_err(|e| Fault::network("torrent", e))?,
        };
        if !response.status().is_success() {
            return Err(http::status_error("torrent", response.status()));
        }
        let mut body = Vec::new();
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(Fault::cancelled()),
                chunk = response.chunk() => chunk.map_err(|e| Fault::network("torrent", e))?,
            };
            let Some(chunk) = chunk else { break };
            if body.len() + chunk.len() > METAINFO_LIMIT {
                return Err(fault("METADATA_TOO_LARGE", "Torrent file exceeds 16 MiB"));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    async fn torrent_probe(
        &self,
        source: &Source,
        bytes: Option<Vec<u8>>,
        peers: Vec<SocketAddr>,
        cancel: &CancellationToken,
    ) -> Result<Probe, Fault> {
        let scratch = tempfile::tempdir().map_err(|e| Fault::io("torrent", e))?;
        let token = cancel.child_token();
        let magnet = bytes.is_none();
        let session = session(&self.torrent, scratch.path(), magnet, token.clone()).await?;
        let add = match bytes {
            Some(bytes) => AddTorrent::TorrentFileBytes(bytes.into()),
            None => AddTorrent::Url(source.url.trim().to_string().into()),
        };
        let options = AddTorrentOptions {
            list_only: true,
            initial_peers: (!peers.is_empty()).then(|| peers.clone()),
            ..Default::default()
        };
        let listed = tokio::select! {
            _ = cancel.cancelled() => Err(Fault::cancelled()),
            _ = tokio::time::sleep(self.torrent.metadata_timeout) => Err(fault(
                "NO_PEERS",
                format!(
                    "No peer supplied torrent metadata within {} s; retry later",
                    self.torrent.metadata_timeout.as_secs()
                ),
            )),
            listed = session.add_torrent(add, Some(options)) => listed
                .map_err(|e| library_fault("TORRENT_INVALID", "Torrent metadata is invalid or unavailable", e)),
        };
        token.cancel();
        session.stop().await;
        let listed = match listed? {
            AddTorrentResponse::ListOnly(listed) => listed,
            _ => {
                return Err(fault(
                    "TORRENT_ERROR",
                    "Unexpected torrent session response",
                ));
            }
        };
        let info_hash = listed.info_hash.as_string();
        let name = listed
            .info
            .name()
            .map(|n| n.to_string())
            .unwrap_or_else(|| info_hash.clone());
        let mut files = Vec::new();
        let mut single = false;
        for (index, details) in listed.info.iter_file_details().enumerate() {
            let attrs = details.attrs();
            if attrs.padding {
                continue;
            }
            if attrs.symlink {
                return Err(fault(
                    "UNSAFE_PATH",
                    "Torrent contains symbolic links; nothing was written",
                ));
            }
            let raw: Vec<String> = details
                .filename
                .iter_components()
                .map(|c| c.into_owned())
                .collect();
            let safe = raw
                .iter()
                .map(|c| safe_component(c))
                .collect::<Result<Vec<_>, _>>()?;
            if raw.is_empty() {
                return Err(fault("UNSAFE_PATH", "Torrent contains an empty file path"));
            }
            files.push(TorrentFile {
                index,
                raw,
                safe,
                len: details.len,
            });
        }
        if files.is_empty() {
            return Err(fault("TORRENT_INVALID", "Torrent lists no files"));
        }
        // A single-file torrent stores its name as the file name.
        if listed.info.info().files.is_none() {
            single = true;
        }
        let total = files
            .iter()
            .try_fold(0u64, |sum, f| sum.checked_add(f.len))
            .ok_or_else(|| fault("TORRENT_INVALID", "Torrent size overflows"))?;
        let probe = Probe {
            id: uuid::Uuid::new_v4().to_string(),
            name: safe_component(&name)?,
            size: Some(total),
            range: false,
            content_type: CONTENT_TYPE.into(),
            etag: None,
            last_modified: None,
            variants: vec![],
            entries: files
                .iter()
                .map(|f| Entry {
                    id: f.index.to_string(),
                    title: format!("{} ({} bytes)", f.safe.join("/"), f.len),
                })
                .collect(),
            preview: false,
        };
        let recipe = Recipe {
            metainfo: hex(&listed.torrent_bytes),
            info_hash,
            peers,
            single,
            files,
        };
        self.store
            .put_document(&format!("torrent:{}", probe.id), &recipe)?;
        Ok(probe)
    }

    fn torrent_recipe(&self, probe_id: &str) -> Result<Recipe, Fault> {
        self.store.document(&format!("torrent:{probe_id}"))
    }

    /// Selected file indices and their byte total, validated against the probe.
    pub(crate) fn torrent_selection(
        &self,
        probe_id: &str,
        files: Option<&[usize]>,
    ) -> Result<(Vec<usize>, u64), Fault> {
        let recipe = self.torrent_recipe(probe_id)?;
        let selected: Vec<usize> = match files {
            None => recipe.files.iter().map(|f| f.index).collect(),
            Some(indices) => {
                for index in indices {
                    if !recipe.files.iter().any(|f| f.index == *index) {
                        return Err(fault(
                            "NOT_FOUND",
                            format!("Torrent has no selectable file index {index}"),
                        ));
                    }
                }
                let mut sorted = indices.to_vec();
                sorted.sort_unstable();
                sorted.dedup();
                sorted
            }
        };
        let total = recipe
            .files
            .iter()
            .filter(|f| selected.contains(&f.index))
            .map(|f| f.len)
            .sum();
        Ok((selected, total))
    }

    pub(crate) async fn prepare_torrent(
        &self,
        probe: &Probe,
        options: crate::model::Options,
    ) -> Result<Task, Fault> {
        let (_, total) = self.torrent_selection(&probe.id, options.files.as_deref())?;
        if total > options.max_bytes {
            return Err(crate::with_probe(
                Fault::new(
                    "BUDGET_EXCEEDED",
                    "policy",
                    "Selected torrent files are larger than the byte budget",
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
            return Err(crate::with_probe(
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
        self.store.create_task(
            &task,
            &[Segment {
                index: 0,
                start: 0,
                end: Some(total),
                done: 0,
            }],
        )?;
        Ok(task)
    }

    pub(crate) async fn run_torrent(
        &self,
        mut task: Task,
        cancel: CancellationToken,
    ) -> Result<Task, Fault> {
        let id = task.id.clone();
        let probe_id = task.probe_id.clone();
        let result = if matches!(task.status, Status::Completed) {
            crate::verify_artifacts(&task).await.map(|()| task.clone())
        } else {
            self.transfer_torrent(&mut task, cancel).await
        };
        result.map_err(|mut error| {
            if !matches!(task.status, Status::Completed) {
                task.status = if error.code == "CANCELLED" || error.code == "NO_PEERS" {
                    Status::Paused
                } else {
                    Status::Failed
                };
                task.last_error = Some(error.code.clone());
                let _ = self.store.save_task(&task);
            }
            error.task_id = Some(id);
            error.probe_id = Some(probe_id);
            error
        })
    }

    async fn transfer_torrent(
        &self,
        task: &mut Task,
        cancel: CancellationToken,
    ) -> Result<Task, Fault> {
        let recipe = self.torrent_recipe(&task.probe_id)?;
        let (selected, total) =
            self.torrent_selection(&task.probe_id, task.options.files.as_deref())?;
        if total > task.options.max_bytes {
            return Err(Fault::new(
                "BUDGET_EXCEEDED",
                "resume",
                "Selected torrent files exceed the budget",
            ));
        }
        let staging = staging_path(task);
        if !matches!(task.status, Status::Finalizing) {
            if fs::symlink_metadata(&staging)
                .await
                .is_ok_and(|m| !m.is_dir() || m.file_type().is_symlink())
            {
                return Err(fault(
                    "UNSAFE_PATH",
                    "Torrent staging path is not a directory",
                ));
            }
            fs::create_dir_all(&staging)
                .await
                .map_err(|e| Fault::io("torrent", e))?;
            task.status = Status::Downloading;
            self.store.save_task(task)?;
            self.download_pieces(task, &recipe, &selected, total, &staging, &cancel)
                .await?;
        }
        self.publish_torrent(task, &recipe, &selected, &staging)
            .await
    }

    async fn download_pieces(
        &self,
        task: &Task,
        recipe: &Recipe,
        selected: &[usize],
        total: u64,
        staging: &Path,
        cancel: &CancellationToken,
    ) -> Result<(), Fault> {
        let token = cancel.child_token();
        let session = session(&self.torrent, staging, true, token.clone()).await?;
        let metainfo = unhex(&recipe.metainfo)?;
        let options = AddTorrentOptions {
            only_files: Some(selected.to_vec()),
            output_folder: Some(staging.to_string_lossy().into_owned()),
            // Only our task-owned staging files are reused; pieces are re-hashed.
            overwrite: true,
            initial_peers: (!recipe.peers.is_empty()).then(|| recipe.peers.clone()),
            ..Default::default()
        };
        let added = tokio::select! {
            _ = cancel.cancelled() => Err(Fault::cancelled()),
            added = session.add_torrent(AddTorrent::TorrentFileBytes(metainfo.into()), Some(options)) =>
                added.map_err(|e| library_fault("TORRENT_ERROR", "Could not start torrent transfer", e)),
        };
        let outcome = match added {
            Err(error) => Err(error),
            Ok(added) => match added.into_handle() {
                None => Err(fault(
                    "TORRENT_ERROR",
                    "Torrent session returned no transfer",
                )),
                Some(handle) => {
                    if handle.info_hash().as_string() != recipe.info_hash {
                        Err(fault("SOURCE_CHANGED", "Torrent identity changed"))
                    } else {
                        self.watch(task, &handle, total, cancel).await
                    }
                }
            },
        };
        token.cancel();
        session.stop().await;
        outcome
    }

    async fn watch(
        &self,
        task: &Task,
        handle: &Arc<librqbit::ManagedTorrent>,
        total: u64,
        cancel: &CancellationToken,
    ) -> Result<(), Fault> {
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        let mut last = (Instant::now(), 0u64);
        let complete = handle.wait_until_completed();
        tokio::pin!(complete);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    self.torrent_checkpoint(task, handle, total)?;
                    return Err(Fault::cancelled());
                }
                done = &mut complete => {
                    done.map_err(|e| library_fault("TORRENT_ERROR", "Torrent transfer failed", e))?;
                    self.torrent_checkpoint(task, handle, total)?;
                    return Ok(());
                }
                _ = tick.tick() => {
                    let done = self.torrent_checkpoint(task, handle, total)?;
                    if done > last.1 {
                        last = (Instant::now(), done);
                    } else if last.0.elapsed() >= self.torrent.stall_timeout {
                        return Err(fault(
                            "NO_PEERS",
                            format!(
                                "No verified progress for {} s; pieces are kept, resume later",
                                self.torrent.stall_timeout.as_secs()
                            ),
                        ));
                    }
                }
            }
        }
    }

    /// Persist verified bytes; returns them for stall detection.
    fn torrent_checkpoint(
        &self,
        task: &Task,
        handle: &Arc<librqbit::ManagedTorrent>,
        total: u64,
    ) -> Result<u64, Fault> {
        let stats = handle.stats();
        if let Some(error) = stats.error {
            return Err(fault("TORRENT_ERROR", "Torrent transfer failed")
                .cause(crate::process::diagnostic(error.as_bytes(), &[])));
        }
        let done = stats.progress_bytes.min(total);
        self.store.checkpoint(
            &task.id,
            &Segment {
                index: 0,
                start: 0,
                end: Some(total),
                done,
            },
        )?;
        Ok(done)
    }

    async fn publish_torrent(
        &self,
        task: &mut Task,
        recipe: &Recipe,
        selected: &[usize],
        staging: &Path,
    ) -> Result<Task, Fault> {
        let mut artifacts = Vec::new();
        let mut size = 0u64;
        for file in recipe.files.iter().filter(|f| selected.contains(&f.index)) {
            let from = file
                .raw
                .iter()
                .fold(staging.to_path_buf(), |p, c| p.join(c));
            let to = if recipe.single {
                task.path.clone()
            } else {
                file.safe.iter().fold(task.path.clone(), |p, c| p.join(c))
            };
            let (actual, digest) = crate::hash(&from).await?;
            if actual != file.len {
                return Err(fault(
                    "INCOMPLETE",
                    "A torrent file has an unexpected size; it was not published",
                ));
            }
            size = size.saturating_add(actual);
            artifacts.push(Artifact {
                path: to,
                size: actual,
                sha256: digest,
                verification: "bittorrent piece SHA-1 verified; local-sha256".into(),
            });
        }
        if size > task.options.max_bytes {
            return Err(Fault::new(
                "BUDGET_EXCEEDED",
                "verify",
                "Completed torrent files exceed budget",
            ));
        }
        task.artifacts = artifacts;
        task.status = Status::Finalizing;
        self.store.save_task(task)?;
        for (file, artifact) in recipe
            .files
            .iter()
            .filter(|f| selected.contains(&f.index))
            .zip(task.artifacts.clone())
        {
            let from = file
                .raw
                .iter()
                .fold(staging.to_path_buf(), |p, c| p.join(c));
            if let Some(parent) = artifact.path.parent() {
                fs::create_dir_all(parent)
                    .await
                    .map_err(|e| Fault::io("finalize", e))?;
            }
            match fs::hard_link(&from, &artifact.path).await {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let (size, digest) = crate::hash(&artifact.path).await?;
                    if size != artifact.size || digest != artifact.sha256 {
                        return Err(Fault::new(
                            "OUTPUT_EXISTS",
                            "finalize",
                            "Another file occupies a destination; it was not overwritten",
                        ));
                    }
                }
                Err(e) => return Err(Fault::io("finalize", e)),
            }
            #[cfg(unix)]
            if let Some(parent) = artifact.path.parent() {
                std::fs::File::open(parent)
                    .and_then(|directory| directory.sync_all())
                    .map_err(|e| Fault::io("finalize", e))?;
            }
        }
        task.status = Status::Completed;
        task.last_error = None;
        self.store.save_task(task)?;
        // Published files are durable links; the task-owned staging tree can go.
        let _ = fs::remove_dir_all(staging).await;
        Ok(task.clone())
    }
}

fn staging_path(task: &Task) -> PathBuf {
    task.path
        .with_file_name(format!(".dl-{}.torrent-staging", task.id))
}

async fn read_local(path: &Path) -> Result<Vec<u8>, Fault> {
    let meta = fs::metadata(path)
        .await
        .map_err(|e| Fault::io("torrent", e))?;
    if !meta.is_file() || meta.len() > METAINFO_LIMIT as u64 {
        return Err(fault(
            "TORRENT_INVALID",
            "Local torrent must be a regular file of at most 16 MiB",
        ));
    }
    fs::read(path).await.map_err(|e| Fault::io("torrent", e))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn unhex(text: &str) -> Result<Vec<u8>, Fault> {
    if !text.len().is_multiple_of(2) {
        return Err(Fault::new(
            "STATE_ERROR",
            "torrent",
            "Corrupt saved metainfo",
        ));
    }
    (0..text.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&text[i..i + 2], 16)
                .map_err(|_| Fault::new("STATE_ERROR", "torrent", "Corrupt saved metainfo"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recognizes_sources() {
        assert_eq!(recognize("magnet:?xt=urn:btih:abc"), Some(Input::Magnet));
        assert_eq!(
            recognize("https://example.org/a/ubuntu.iso.torrent?x=1"),
            Some(Input::Remote)
        );
        assert_eq!(recognize("https://example.org/a.iso"), None);
        let path = std::env::temp_dir().join("a.torrent");
        let url = reqwest::Url::from_file_path(&path).unwrap();
        assert_eq!(recognize(url.as_str()), Some(Input::Local(path)));
        assert_eq!(recognize("file:///etc/passwd"), None);
    }
    #[test]
    fn magnet_peer_hints() {
        let peers = magnet_peers(
            "magnet:?xt=urn:btih:x&x.pe=127.0.0.1:6881&x.pe=host.example:1&x.pe=%5B::1%5D%3A7",
        );
        assert_eq!(
            peers,
            vec![
                "127.0.0.1:6881".parse().unwrap(),
                "[::1]:7".parse().unwrap()
            ]
        );
    }
    #[test]
    fn unsafe_components_are_refused() {
        for bad in ["", ".", "..", "a/b", "a\\b", "a\0b", "a\x1bb"] {
            assert_eq!(
                safe_component(bad).unwrap_err().code,
                "UNSAFE_PATH",
                "{bad:?}"
            );
        }
        assert_eq!(safe_component("CON.txt").unwrap(), "_CON.txt");
        assert_eq!(unhex(&hex(b"d4:spam")).unwrap(), b"d4:spam");
    }
}
