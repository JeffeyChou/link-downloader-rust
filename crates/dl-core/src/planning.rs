use crate::{
    Engine, check_source_identity, http, media,
    model::{Fault, Options, Status, Task},
    with_probe,
};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub id: String,
    pub probe_id: String,
    #[serde(default)]
    pub name: String,
    pub options: Options,
    pub expected_bytes: Option<u64>,
    pub notes: Vec<String>,
    pub task_id: Option<String>,
}
impl Engine {
    pub fn plan(&self, id: &str, options: Options) -> Result<Plan, Fault> {
        self.make_plan(id, options)
    }
    pub(crate) fn make_plan(&self, id: &str, mut options: Options) -> Result<Plan, Fault> {
        options.validate()?;
        let (probe, _) = self.store.probe(id)?;
        if probe.content_type == "application/x-dl-collection" {
            return Err(with_probe(
                Fault::new(
                    "SELECTION_REQUIRED",
                    "plan",
                    "Expand and select collection entries explicitly",
                ),
                &probe,
            ));
        }
        let mut notes = vec![];
        let size = if probe.content_type == crate::torrent::CONTENT_TYPE {
            let (_, total) = self
                .torrent_selection(&probe.id, options.files.as_deref())
                .map_err(|e| with_probe(e, &probe))?;
            notes.push(
                "BitTorrent uploads to peers only while downloading; no seeding after completion"
                    .into(),
            );
            Some(total)
        } else if options.files.is_some() {
            return Err(with_probe(
                Fault::new(
                    "INVALID_ARGUMENT",
                    "plan",
                    "files selects torrent files only",
                ),
                &probe,
            ));
        } else if probe.variants.is_empty() {
            probe.size
        } else {
            let selected = media::select(&probe, &options).map_err(|e| with_probe(e, &probe))?;
            options.variant = Some(selected.id.clone());
            if selected.estimated {
                notes.push("Size is an estimate; transfer enforces an actual-byte cap".into());
            }
            notes.push(if selected.transport == "hls" {
                "Retained fragments, assembly and final output can use roughly three times the content budget on disk"
            } else {
                "Retained tracks plus final output can use roughly twice the content budget on disk"
            }.into());
            selected.size
        };
        if size.is_some_and(|s| s > options.max_bytes) {
            return Err(with_probe(
                Fault::new("BUDGET_EXCEEDED", "plan", "Source exceeds budget"),
                &probe,
            ));
        }
        if size.is_none() && !options.allow_unknown {
            return Err(with_probe(
                Fault::new(
                    "SIZE_UNKNOWN",
                    "plan",
                    "Unknown size requires explicit permission",
                ),
                &probe,
            ));
        }
        options.output = std::path::absolute(options.output).map_err(|e| Fault::io("plan", e))?;
        let plan = Plan {
            id: uuid::Uuid::new_v4().to_string(),
            probe_id: id.into(),
            name: probe.name.clone(),
            options,
            expected_bytes: size,
            notes,
            task_id: None,
        };
        self.store
            .put_document(&format!("plan:{}", plan.id), &plan)?;
        Ok(plan)
    }
    pub fn saved_plan(&self, id: &str) -> Result<Plan, Fault> {
        self.store.document(&format!("plan:{id}"))
    }
    pub async fn execute(&self, id: &str, cancel: CancellationToken) -> Result<Task, Fault> {
        let _guard = self.store.lock()?;
        self.execute_locked(id, cancel).await
    }
    pub(crate) async fn execute_locked(
        &self,
        id: &str,
        cancel: CancellationToken,
    ) -> Result<Task, Fault> {
        let mut plan = self.saved_plan(id)?;
        let task = if let Some(id) = &plan.task_id {
            self.store.task(id)?
        } else {
            let (probe, source) = self.store.probe(&plan.probe_id)?;
            let task = if probe.content_type == crate::torrent::CONTENT_TYPE {
                self.prepare_torrent(&probe, plan.options.clone()).await?
            } else if probe.variants.is_empty() {
                let fresh = http::inspect(&self.client, &source, &cancel).await?;
                check_source_identity(&probe, &fresh)?;
                self.prepare(&probe, plan.options.clone()).await?
            } else {
                self.prepare_media(probe, plan.options.clone()).await?
            };
            plan.task_id = Some(task.id.clone());
            self.store
                .put_document(&format!("plan:{}", plan.id), &plan)?;
            task
        };
        // Task binding is durable before any payload transfer starts. Retrying an
        // execute after a crash resumes this ID rather than creating another download.
        if task.variant.is_some() && !matches!(task.status, Status::Completed) {
            self.resume_media(task, cancel).await
        } else if self.is_torrent(&task)? {
            self.run_torrent(task, cancel).await
        } else {
            self.resume_native(task, cancel).await
        }
    }
}
