//! Hand resolved transfer requests to an external downloader front end (the
//! Gopeed extension) and finalize what only dl can do (stream-copy merge).
//!
//! SECURITY: a handoff deliberately exports private, often signed, media URLs
//! and their public request headers to the caller, which then transfers them
//! itself. Only the loopback, token-protected `dl serve` exposes it. Sources
//! carrying credential headers (cookies, authorization, API keys) are refused:
//! site metadata cookies never reach media requests in dl, and must not reach
//! another program either.
use crate::{
    Engine, http, media,
    model::{Fault, Options, Source},
    torrent,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use tokio::fs;
use tokio_util::sync::CancellationToken;

const COLLECTION: &str = "application/x-dl-collection";

#[derive(Clone, Debug, Serialize)]
pub struct Handoff {
    /// Folder/resource name for the front end.
    pub name: String,
    pub files: Vec<HandoffFile>,
    /// Present when the files are separate tracks dl must merge afterwards.
    pub merge: Option<String>,
    pub notes: Vec<String>,
}
#[derive(Clone, Debug, Serialize)]
pub struct HandoffFile {
    pub name: String,
    pub size: Option<u64>,
    pub url: String,
    pub headers: BTreeMap<String, String>,
}

/// Private merge plan, keyed by an unguessable ID.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct MergePlan {
    output: String,
    extension: String,
    /// Expected part file names and sizes, in ffmpeg input order.
    parts: Vec<(String, Option<u64>)>,
    /// Reported completed part paths, by part name.
    done: BTreeMap<String, PathBuf>,
    remove_parts: bool,
    merged: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "status")]
pub enum MergeStatus {
    Waiting { missing: Vec<String> },
    Merged { path: PathBuf },
}

fn fault(code: &str, message: &str) -> Fault {
    let mut error = Fault::new(code, "handoff", message);
    error.docs_refs.push("docs/gopeed.md".into());
    error
}

/// Headers that may leave dl with a handed-off request.
fn exportable(source: &Source) -> Result<BTreeMap<String, String>, Fault> {
    let mut headers = BTreeMap::new();
    for (name, value) in &source.headers {
        let lower = name.to_ascii_lowercase();
        if http::public_header(&lower) || lower == "referer" || lower == "origin" {
            headers.insert(name.clone(), value.clone());
        } else {
            return Err(fault(
                "COOKIE_SCOPE",
                "This source needs private request headers; download it with dl directly",
            ));
        }
    }
    Ok(headers)
}
fn file(
    client: &http::Client,
    source: &Source,
    name: String,
    size: Option<u64>,
) -> Result<HandoffFile, Fault> {
    // Same URL validation as a native transfer.
    let _validated = http::request(
        client,
        &Source {
            url: source.url.clone(),
            name: None,
            headers: BTreeMap::new(),
        },
    )?;
    Ok(HandoffFile {
        name: http::safe_name(&name)?,
        size,
        url: source.url.clone(),
        headers: exportable(source)?,
    })
}

impl Engine {
    /// Resolve a link into direct requests for an external downloader.
    pub async fn handoff(
        &self,
        source: Source,
        options: Options,
        remove_parts: bool,
        cancel: CancellationToken,
    ) -> Result<Handoff, Fault> {
        options.validate()?;
        let probe = self.probe(source, cancel).await?;
        let (_, origin) = self.store.probe(&probe.id)?;
        if probe.content_type == torrent::CONTENT_TYPE {
            return Err(fault(
                "UNSUPPORTED_TRANSPORT",
                "Torrents are not handed off; Gopeed downloads them natively, or use dl directly",
            ));
        }
        if probe.content_type == COLLECTION {
            let recipe: media::Recipe = self.store.document(&format!("media:{}", probe.id))?;
            let mut files = Vec::new();
            for entry in &probe.entries {
                let Some(source) = recipe.entries.get(&entry.id) else {
                    continue;
                };
                // Direct gallery assets carry file names; playlist entries are
                // pages that would each need their own resolution.
                if source.name.is_none() {
                    return Err(fault(
                        "SELECTION_REQUIRED",
                        "This is a playlist; send each item's own link instead",
                    ));
                }
                files.push(file(&self.client, source, entry.title.clone(), None)?);
            }
            return Ok(Handoff {
                name: probe.name,
                files,
                merge: None,
                notes: vec!["Select gallery items in the front end".into()],
            });
        }
        if probe.variants.is_empty() {
            if probe.size.is_some_and(|size| size > options.max_bytes) {
                return Err(fault(
                    "BUDGET_EXCEEDED",
                    "Source is larger than the byte budget",
                ));
            }
            let name = probe.name.clone();
            return Ok(Handoff {
                name: stem(&name),
                files: vec![file(&self.client, &origin, name, probe.size)?],
                merge: None,
                notes: vec![],
            });
        }
        // Media: the front end can only fetch plain HTTP(S) tracks.
        let mut native = probe.clone();
        native.variants.retain(|v| v.native_http);
        if native.variants.is_empty() {
            return Err(fault(
                "UNSUPPORTED_TRANSPORT",
                "Only streaming (HLS) formats are offered; download this link with dl directly",
            ));
        }
        let selected = media::select(&native, &options)?;
        let recipe: media::Recipe = self.store.document(&format!("media:{}", probe.id))?;
        let inputs = recipe
            .variants
            .get(&selected.id)
            .filter(|inputs| !inputs.is_empty() && inputs.len() <= 2)
            .ok_or_else(|| fault("STATE_ERROR", "Selected format has no usable tracks"))?;
        let output = format!("{}.{}", probe.name, selected.extension);
        if inputs.len() == 1 {
            return Ok(Handoff {
                name: probe.name.clone(),
                files: vec![file(&self.client, &inputs[0], output, selected.size)?],
                merge: None,
                notes: vec![selected.label.clone()],
            });
        }
        let mut files = Vec::new();
        let mut parts = Vec::new();
        for (index, input) in inputs.iter().enumerate() {
            let extension = input
                .name
                .as_deref()
                .and_then(|n| n.rsplit_once('.'))
                .map_or("bin", |(_, e)| e);
            let name = format!("{}.track{index}.{extension}", probe.name);
            // Per-track sizes are not tracked separately; the merge checks files.
            files.push(file(&self.client, input, name.clone(), None)?);
            parts.push((http::safe_name(&name)?, None));
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.store.put_document(
            &format!("handoff-merge:{id}"),
            &MergePlan {
                output: http::safe_name(&output)?,
                extension: selected.extension.clone(),
                parts,
                done: BTreeMap::new(),
                remove_parts,
                merged: None,
            },
        )?;
        Ok(Handoff {
            name: probe.name.clone(),
            files,
            merge: Some(id),
            notes: vec![
                selected.label.clone(),
                "Video and audio download separately; dl merges them when both are done".into(),
            ],
        })
    }

    /// Record that the front end finished one part; merge once all are present.
    pub async fn handoff_part_done(
        &self,
        id: &str,
        path: &Path,
        cancel: CancellationToken,
    ) -> Result<MergeStatus, Fault> {
        if uuid::Uuid::parse_str(id).is_err() {
            return Err(fault("NOT_FOUND", "Unknown merge ID"));
        }
        let key = format!("handoff-merge:{id}");
        let mut plan: MergePlan = self
            .store
            .document(&key)
            .map_err(|_| fault("NOT_FOUND", "Unknown merge ID"))?;
        if let Some(path) = &plan.merged {
            return Ok(MergeStatus::Merged { path: path.clone() });
        }
        let path = std::path::absolute(path).map_err(|e| Fault::io("handoff", e))?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        // Only the exact part files this plan created may be read or removed.
        if !plan.parts.iter().any(|(part, _)| *part == name) {
            return Err(fault(
                "UNSAFE_PATH",
                "Reported file is not a part of this merge",
            ));
        }
        let metadata = fs::symlink_metadata(&path)
            .await
            .map_err(|e| Fault::io("handoff", e))?;
        if !metadata.is_file() {
            return Err(fault("UNSAFE_PATH", "Reported part is not a regular file"));
        }
        if let Some((_, other)) = plan.done.iter().find(|(part, _)| **part != name)
            && other.parent() != path.parent()
        {
            return Err(fault("UNSAFE_PATH", "Merge parts must be in one folder"));
        }
        plan.done.insert(name, path.clone());
        self.store.put_document(&key, &plan)?;
        let missing: Vec<String> = plan
            .parts
            .iter()
            .filter(|(part, _)| !plan.done.contains_key(part))
            .map(|(part, _)| part.clone())
            .collect();
        if !missing.is_empty() {
            return Ok(MergeStatus::Waiting { missing });
        }
        let directory = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let inputs: Vec<PathBuf> = plan
            .parts
            .iter()
            .map(|(part, _)| plan.done[part].clone())
            .collect();
        let target = directory.join(&plan.output);
        if fs::symlink_metadata(&target).await.is_ok() {
            return Err(fault(
                "OUTPUT_EXISTS",
                "The merged file name already exists; nothing was overwritten",
            ));
        }
        let staging = directory.join(format!(".dl-merge-{id}.part.{}", plan.extension));
        let _ = fs::remove_file(&staging).await;
        let merged = media::merge(&self.tools, &inputs, &staging, &plan.extension, &cancel).await;
        if let Err(error) = merged {
            let _ = fs::remove_file(&staging).await;
            return Err(error);
        }
        match fs::hard_link(&staging, &target).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = fs::remove_file(&staging).await;
                return Err(fault(
                    "OUTPUT_EXISTS",
                    "The merged file name already exists; nothing was overwritten",
                ));
            }
            Err(e) => return Err(Fault::io("handoff", e)),
        }
        let _ = fs::remove_file(&staging).await;
        plan.merged = Some(target.clone());
        self.store.put_document(&key, &plan)?;
        if plan.remove_parts {
            for input in &inputs {
                let _ = fs::remove_file(input).await;
            }
        }
        Ok(MergeStatus::Merged { path: target })
    }
}

fn stem(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_public_headers_leave_dl() {
        let mut source = Source::url("https://cdn.example/v.mp4".into());
        source.headers.insert("User-Agent".into(), "x".into());
        source.headers.insert("Referer".into(), "https://a/".into());
        assert_eq!(exportable(&source).unwrap().len(), 2);
        source.headers.insert("Cookie".into(), "secret".into());
        assert_eq!(exportable(&source).unwrap_err().code, "COOKIE_SCOPE");
        assert_eq!(stem("a.tar.gz"), "a.tar");
        assert_eq!(stem(".hidden"), ".hidden");
    }

    fn plan(engine: &Engine) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        engine
            .store
            .put_document(
                &format!("handoff-merge:{id}"),
                &MergePlan {
                    output: "a.mp4".into(),
                    extension: "mp4".into(),
                    parts: vec![("a.track0.mp4".into(), None), ("a.track1.m4a".into(), None)],
                    done: BTreeMap::new(),
                    remove_parts: true,
                    merged: None,
                },
            )
            .unwrap();
        id
    }

    #[tokio::test]
    async fn reported_parts_are_confined_to_the_plan() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(dir.path().join("home")).unwrap();
        let cancel = CancellationToken::new;
        let id = plan(&engine);
        let (one, two) = (dir.path().join("one"), dir.path().join("two"));
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        // Foreign file names are never read or removed.
        let code = |r: Result<MergeStatus, Fault>| r.unwrap_err().code.clone();
        assert_eq!(
            code(
                engine
                    .handoff_part_done(&id, Path::new("/etc/passwd"), cancel())
                    .await
            ),
            "UNSAFE_PATH"
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/passwd", one.join("a.track0.mp4")).unwrap();
            assert_eq!(
                code(
                    engine
                        .handoff_part_done(&id, &one.join("a.track0.mp4"), cancel())
                        .await
                ),
                "UNSAFE_PATH"
            );
            std::fs::remove_file(one.join("a.track0.mp4")).unwrap();
        }
        std::fs::write(one.join("a.track0.mp4"), b"v").unwrap();
        std::fs::write(two.join("a.track1.m4a"), b"a").unwrap();
        assert_eq!(
            engine
                .handoff_part_done(&id, &one.join("a.track0.mp4"), cancel())
                .await
                .unwrap(),
            MergeStatus::Waiting {
                missing: vec!["a.track1.m4a".into()]
            }
        );
        assert_eq!(
            code(
                engine
                    .handoff_part_done(&id, &two.join("a.track1.m4a"), cancel())
                    .await
            ),
            "UNSAFE_PATH",
            "parts must share one folder"
        );
        // An existing merged name is never overwritten (checked before ffmpeg).
        std::fs::write(one.join("a.track1.m4a"), b"a").unwrap();
        std::fs::write(one.join("a.mp4"), b"user file").unwrap();
        assert_eq!(
            code(
                engine
                    .handoff_part_done(&id, &one.join("a.track1.m4a"), cancel())
                    .await
            ),
            "OUTPUT_EXISTS"
        );
        assert_eq!(std::fs::read(one.join("a.mp4")).unwrap(), b"user file");
        assert!(one.join("a.track0.mp4").exists() && one.join("a.track1.m4a").exists());
        assert_eq!(
            code(
                engine
                    .handoff_part_done("not-a-uuid", &one.join("a.mp4"), cancel())
                    .await
            ),
            "NOT_FOUND"
        );
    }
}
