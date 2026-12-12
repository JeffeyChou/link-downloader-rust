//! Explicit recursive selection reuses frozen plans and the existing batch budget.
use super::{DownloadRequest, ShareRequest, fault, root};
use crate::{
    Engine,
    batch::BatchPlan,
    http,
    model::{Fault, Options},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderRequest {
    pub share: ShareRequest,
    #[serde(default)]
    pub allow_save: bool,
    #[serde(default = "root")]
    pub destination: String,
    #[serde(default)]
    pub options: Options,
    /// Match relative paths by substring, with * and ? as optional wildcards.
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub plan_only: bool,
}
#[derive(Serialize)]
pub(super) struct Selected {
    pub(super) parent: String,
    pub(super) id: String,
    pub(super) path: PathBuf,
    pub(super) size: u64,
}
fn patterns(values: &[String]) -> Result<Vec<regex::Regex>, Fault> {
    if values.len() > 32 {
        return Err(fault("INVALID_ARGUMENT", "Use at most 32 filters"));
    }
    values
        .iter()
        .map(|v| {
            if v.is_empty() || v.len() > 256 {
                return Err(fault(
                    "INVALID_ARGUMENT",
                    "Use a nonempty filter of up to 256 bytes",
                ));
            }
            let mut exp = regex::escape(v);
            if v.contains(['*', '?']) {
                exp = format!("^{}$", exp.replace("\\*", ".*").replace("\\?", "."))
            }
            regex::Regex::new(&exp).map_err(|_| fault("INVALID_ARGUMENT", "Invalid path filter"))
        })
        .collect()
}
fn check_directory(path: &Path) -> Result<(), Fault> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if !m.is_dir() => Err(fault(
            "UNSAFE_PATH",
            "A selected output directory is occupied by a file or symbolic link",
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Fault::io("pan", e)),
    }
}
impl Engine {
    pub(super) async fn walk_share(
        &self,
        share_root: &ShareRequest,
        includes: &[String],
        excludes: &[String],
        file_limit: usize,
        cancel: CancellationToken,
    ) -> Result<(Vec<Selected>, u64), Fault> {
        let include = patterns(includes)?;
        let exclude = patterns(excludes)?;
        let link = super::Link::parse(share_root)?;
        let cloud = (link.provider != super::Provider::Quark)
            .then(|| super::Cloud::new(self, link))
            .transpose()?;
        let mut stack = vec![(share_root.parent.clone(), PathBuf::new())];
        let mut directories = HashSet::new();
        let mut paths = HashSet::new();
        let mut files = Vec::new();
        let mut count = 0usize;
        let mut total = 0u64;
        // Four independent directory reads keep large Gopeed previews inside
        // its event deadline. The ordinary batch command retains DFS order.
        use futures_util::{StreamExt, stream};
        let parallelism = if file_limit > 200 { 4 } else { 1 };
        while !stack.is_empty() {
            let batch = stack.split_off(stack.len().saturating_sub(parallelism));
            for (parent, _) in &batch {
                if !directories.insert(parent.clone()) || directories.len() > 500 {
                    return Err(fault(
                        "PAN_LIST_LIMIT",
                        "Repeated directory or traversal exceeds 500 directories",
                    ));
                }
            }
            let mut listings=stream::iter(batch.into_iter().map(|(parent,relative)|{
                let cloud=cloud.as_ref();let cancel=cancel.clone();
                async move{
                    let entries=if let Some(cloud)=cloud{
                        tokio::select!{biased;_=cancel.cancelled()=>return Err(Fault::cancelled()),v=cloud.list(parent.clone())=>v?}
                    }else{
                        self.pan_list(ShareRequest{parent:parent.clone(),..share_root.clone()},cancel).await?
                    };
                    Ok::<_,Fault>((parent,relative,entries))
                }
            })).buffered(parallelism);
            while let Some(result) = listings.next().await {
                let (parent, relative, listing) = result?;
                for e in listing.entries {
                    count += 1;
                    if count > 10000 {
                        return Err(fault(
                            "PAN_LIST_LIMIT",
                            "Recursive listing exceeds 10000 entries",
                        ));
                    }
                    let path = relative.join(http::safe_name(&e.name)?);
                    let display = path.to_string_lossy().replace('\\', "/");
                    if exclude.iter().any(|r| r.is_match(&display)) {
                        continue;
                    }
                    if !paths.insert(display.to_lowercase()) {
                        return Err(fault(
                            "OUTPUT_EXISTS",
                            "Share names collide after filename normalization",
                        ));
                    }
                    if e.is_dir {
                        stack.push((e.id, path));
                        continue;
                    }
                    if !include.is_empty() && !include.iter().any(|r| r.is_match(&display)) {
                        continue;
                    }
                    if files.len() == file_limit {
                        return Err(fault(
                            "PAN_LIST_LIMIT",
                            &format!("Select at most {file_limit} files"),
                        ));
                    }
                    total = total
                        .checked_add(e.size)
                        .ok_or_else(|| fault("BUDGET_EXCEEDED", "Selected sizes overflow"))?;
                    files.push(Selected {
                        parent: parent.clone(),
                        id: e.id,
                        path,
                        size: e.size,
                    });
                }
            }
        }
        Ok((files, total))
    }
    pub async fn pan_folder(
        &self,
        req: FolderRequest,
        cancel: CancellationToken,
    ) -> Result<Value, Fault> {
        req.options.validate()?;
        if req.options.files.is_some() {
            return Err(fault(
                "INVALID_ARGUMENT",
                "Use include/exclude or pan download to select cloud files",
            ));
        }
        let (mut files, total) = self
            .walk_share(&req.share, &req.include, &req.exclude, 200, cancel.clone())
            .await?;
        if req.dry_run {
            return Ok(json!({"files":files,"total_bytes":total}));
        }
        if files.is_empty() {
            return Err(fault("SELECTION_REQUIRED", "No matching files"));
        }
        if total > req.options.max_bytes {
            return Err(fault(
                "BUDGET_EXCEEDED",
                "Selected files exceed the shared budget",
            ));
        }
        // Check every intended path before authorizing the first provider save.
        for file in &files {
            for parent in file.path.ancestors().skip(1) {
                check_directory(&req.options.output.join(parent))?;
            }
            match std::fs::symlink_metadata(req.options.output.join(&file.path)) {
                Ok(_) => {
                    return Err(fault(
                        "OUTPUT_EXISTS",
                        "A selected destination already exists",
                    ));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(Fault::io("pan", e)),
            }
        }
        // Empty files have zero charge; schedule them before the last byte of
        // an exact-fit batch can exhaust the shared allowance.
        files.sort_by_key(|f| f.size != 0);
        // A single explicit folder operation has one cloud account, including
        // when another program switches the active alias during enumeration.
        let scoped;
        let resolver = if super::Link::parse(&req.share)?.provider == super::Provider::Quark {
            let id = self
                .selected_quark()?
                .ok_or_else(|| super::cloud::login("quark"))?
                .id;
            scoped = self.pinned_quark(&id);
            &scoped
        } else {
            self
        };
        let mut plans = Vec::new();
        for file in files {
            let req_file = DownloadRequest {
                share: ShareRequest {
                    parent: file.parent,
                    ..req.share.clone()
                },
                file_id: file.id,
                allow_save: req.allow_save,
                destination: req.destination.clone(),
                options: Options {
                    output: req
                        .options
                        .output
                        .join(file.path.parent().expect("relative filename")),
                    max_bytes: file.size.max(1),
                    ..req.options.clone()
                },
            };
            let resolved = resolver.pan_resolve(&req_file, cancel.clone()).await?;
            if resolved.probe.size != Some(file.size)
                || file.path.file_name() != Some(std::ffi::OsStr::new(&resolved.probe.name))
            {
                return Err(fault(
                    "SOURCE_CHANGED",
                    "A selected file changed since listing; check retained cloud copies before retrying",
                ));
            }
            plans.push(self.make_plan(&resolved.probe.id, req_file.options)?);
        }
        let batch = BatchPlan {
            id: uuid::Uuid::new_v4().to_string(),
            plans,
            max_bytes: req.options.max_bytes,
            known_bytes: total,
            unknown_items: 0,
        };
        self.store
            .put_document(&format!("batch:{}", batch.id), &batch)?;
        if req.plan_only {
            Ok(json!(batch))
        } else {
            Ok(json!(self.execute_batch(&batch.id, cancel).await?))
        }
    }
}
