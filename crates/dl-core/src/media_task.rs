use crate::{
    Engine, http, media,
    model::{Fault, Options, Probe, Status, Task},
    partial_path, with_probe,
};
use tokio::fs;
use tokio_util::sync::CancellationToken;

impl Engine {
    pub(crate) async fn start_media(
        &self,
        probe: Probe,
        options: Options,
        cancel: CancellationToken,
    ) -> Result<Task, Fault> {
        let task = self.prepare_media(probe, options).await?;
        self.resume_media(task, cancel).await
    }
    pub(crate) async fn prepare_media(
        &self,
        mut probe: Probe,
        options: Options,
    ) -> Result<Task, Fault> {
        let variant = media::select(&probe, &options)
            .map_err(|e| with_probe(e, &probe))?
            .clone();
        let stem: String = probe
            .name
            .chars()
            .scan(0usize, |n, c| {
                *n += c.len_utf8();
                (*n <= 160).then_some(c)
            })
            .collect();
        probe.name = http::safe_name(&format!("{stem}.{}", variant.extension))?;
        probe.size = variant.size;
        let mut task = self.prepare(&probe, options).await?;
        task.variant = Some(variant.id);
        self.store.save_task(&task)?;
        Ok(task)
    }
    pub(crate) async fn resume_media(
        &self,
        mut task: Task,
        cancel: CancellationToken,
    ) -> Result<Task, Fault> {
        if matches!(task.status, Status::Finalizing) {
            return self.finalize(task).await;
        }
        let result = self.media_tracks(&mut task, &cancel).await;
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
                if let Some(child) = fault.task_id.take() {
                    let outcome = fault.code.clone();
                    fault.attempts.push(crate::model::Attempt {
                        component: format!("child-task:{child}"),
                        outcome,
                    });
                }
                fault.task_id = Some(task.id);
                fault.probe_id = Some(task.probe_id);
                Err(fault)
            }
        }
    }
    async fn media_tracks(&self, task: &mut Task, cancel: &CancellationToken) -> Result<(), Fault> {
        let probe = self.saved_probe(&task.probe_id)?;
        if probe
            .variants
            .iter()
            .any(|v| Some(v.id.as_str()) == task.variant.as_deref() && v.transport == "hls")
        {
            return self.hls_tracks(task, cancel).await;
        }
        let recipe: media::Recipe = self.store.document(&format!("media:{}", task.probe_id))?;
        let sources = recipe
            .variants
            .get(task.variant.as_deref().unwrap_or_default())
            .ok_or_else(|| Fault::new("STATE_ERROR", "media", "Saved variant recipe is missing"))?;
        let inputs = self.acquire_inputs(task, sources, cancel).await?;
        self.finish_media(task, &inputs, false, cancel).await
    }
    pub(crate) async fn acquire_inputs(
        &self,
        task: &mut Task,
        sources: &[crate::model::Source],
        cancel: &CancellationToken,
    ) -> Result<Vec<std::path::PathBuf>, Fault> {
        let mut remaining = task.options.max_bytes;
        let mut inputs = vec![];
        task.input_count = Some(sources.len());
        task.status = Status::Downloading;
        task.last_error = None;
        self.store.save_task(task)?;
        for (index, source) in sources.iter().enumerate() {
            if remaining == 0 {
                return Err(Fault::new(
                    "BUDGET_EXCEEDED",
                    "media",
                    "No content budget remains for the next input",
                ));
            }
            if cancel.is_cancelled() {
                return Err(Fault::cancelled());
            }
            let mut child = if let Some(id) = task.children.get(index) {
                self.store.task(id)?
            } else {
                let probe = http::inspect(&self.client, source, cancel).await?;
                self.store.put_probe(&probe, source)?;
                let options = Options {
                    output: self.store.home.join("media").join(&task.id),
                    max_bytes: remaining,
                    allow_unknown: task.options.allow_unknown,
                    connections: task.options.connections,
                    ..Options::default()
                };
                let child = self.prepare(&probe, options).await?;
                task.children.push(child.id.clone());
                self.store.save_task(task)?;
                child
            };
            if !matches!(child.status, Status::Completed) {
                child.options.max_bytes = child.options.max_bytes.min(remaining);
                self.store.save_task(&child)?;
            }
            let completed = self.resume_native(child, cancel.child_token()).await?;
            let artifact = completed.artifacts.first().ok_or_else(|| {
                Fault::new("STATE_ERROR", "media", "Child completed without artifact")
            })?;
            remaining = remaining.checked_sub(artifact.size).ok_or_else(|| {
                Fault::new(
                    "BUDGET_EXCEEDED",
                    "media",
                    "Combined input tracks exceed budget",
                )
            })?;
            inputs.push(artifact.path.clone());
        }
        Ok(inputs)
    }
    pub(crate) async fn finish_media(
        &self,
        task: &mut Task,
        inputs: &[std::path::PathBuf],
        remux: bool,
        cancel: &CancellationToken,
    ) -> Result<(), Fault> {
        if inputs.is_empty() || inputs.len() > 2 {
            return Err(Fault::new(
                "STATE_ERROR",
                "media",
                "Expected one or two media tracks",
            ));
        }
        let partial = partial_path(task);
        if let Ok(meta) = fs::symlink_metadata(&partial).await {
            if !meta.is_file() {
                return Err(Fault::new(
                    "UNSAFE_PATH",
                    "merge",
                    "Media staging path is not a regular file",
                ));
            }
            // Only this task's incomplete merge output is discarded. Downloaded inputs remain.
            fs::remove_file(&partial)
                .await
                .map_err(|e| Fault::io("merge", e))?;
        }
        // ffmpeg chooses its own file mode. Keep its output behind a private
        // directory until permissions and the content budget have been checked.
        let staging = partial.with_extension("stage");
        let builder = &mut fs::DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        if let Err(error) = builder.create(&staging).await {
            if error.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(Fault::io("merge", error));
            }
            if !fs::symlink_metadata(&staging)
                .await
                .map_err(|e| Fault::io("merge", e))?
                .is_dir()
            {
                return Err(Fault::new(
                    "UNSAFE_PATH",
                    "merge",
                    "Private staging directory is not a directory",
                ));
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o700))
                .await
                .map_err(|e| Fault::io("merge", e))?;
        }
        let staged = staging.join("output");
        if let Ok(meta) = fs::symlink_metadata(&staged).await {
            if !meta.is_file() {
                return Err(Fault::new(
                    "UNSAFE_PATH",
                    "merge",
                    "Private merge output is not a regular file",
                ));
            }
            fs::remove_file(&staged)
                .await
                .map_err(|e| Fault::io("merge", e))?;
        }
        if inputs.len() == 1 && remux {
            media::remux(
                &self.tools,
                &inputs[0],
                &staged,
                task.path
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("mp4"),
                cancel,
            )
            .await?;
        } else if inputs.len() == 1 {
            fs::copy(&inputs[0], &staged)
                .await
                .map_err(|e| Fault::io("merge", e))?;
        } else {
            media::merge(
                &self.tools,
                inputs,
                &staged,
                task.path
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("mkv"),
                cancel,
            )
            .await?;
        }
        fs::File::open(&staged)
            .await
            .map_err(|e| Fault::io("merge", e))?
            .sync_all()
            .await
            .map_err(|e| Fault::io("merge", e))?;
        if fs::metadata(&staged)
            .await
            .map_err(|e| Fault::io("merge", e))?
            .len()
            > task.options.max_bytes
        {
            return Err(Fault::new(
                "BUDGET_EXCEEDED",
                "merge",
                "Merged output exceeds byte budget; inputs retained",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o600))
                .await
                .map_err(|e| Fault::io("merge", e))?;
            fs::File::open(&staged)
                .await
                .map_err(|e| Fault::io("merge", e))?
                .sync_all()
                .await
                .map_err(|e| Fault::io("merge", e))?;
        }
        fs::rename(&staged, &partial)
            .await
            .map_err(|e| Fault::io("merge", e))?;
        fs::remove_dir(&staging)
            .await
            .map_err(|e| Fault::io("merge", e))?;
        task.status = Status::Finalizing;
        self.store.save_task(task)?;
        Ok(())
    }
}
