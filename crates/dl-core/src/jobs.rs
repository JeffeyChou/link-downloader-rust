//! Optional durable, deterministic queue. All payload work uses the normal core API.
use crate::{
    Engine, api,
    model::{Fault, Options},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Blocked,
    Paused,
    Cancelled,
    Interrupted,
}
impl JobStatus {
    pub(crate) fn key(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Blocked => "blocked",
            Self::Paused => "paused",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct SavedJob {
    pub id: String,
    pub operation: String,
    pub input: Value,
    pub status: JobStatus,
    pub cancel_requested: bool,
    pub attempts: u64,
    pub probe_id: Option<String>,
    pub plan_id: Option<String>,
    pub task_id: Option<String>,
    pub batch_id: Option<String>,
    pub result: Option<Value>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub operation: String,
    pub status: JobStatus,
    pub cancel_requested: bool,
    pub attempts: u64,
    pub probe_id: Option<String>,
    pub plan_id: Option<String>,
    pub task_id: Option<String>,
    pub batch_id: Option<String>,
    pub result: Option<Value>,
}
impl Engine {
    fn public_job(&self, job: SavedJob) -> Result<Job, Fault> {
        let task_id = if job.task_id.is_some() {
            job.task_id.clone()
        } else if let Some(id) = &job.plan_id {
            self.saved_plan(id)?.task_id
        } else {
            None
        };
        Ok(Job {
            id: job.id,
            operation: job.operation,
            status: job.status,
            cancel_requested: job.cancel_requested,
            attempts: job.attempts,
            probe_id: job.probe_id,
            plan_id: job.plan_id,
            task_id,
            batch_id: job.batch_id,
            result: job.result,
        })
    }
    pub fn job(&self, id: &str) -> Result<Job, Fault> {
        self.public_job(self.store.job(id)?)
    }
    pub fn jobs(&self, limit: usize) -> Result<Vec<Job>, Fault> {
        if !(1..=100).contains(&limit) {
            return Err(api::input_error("Job limit must be 1..100"));
        }
        self.store
            .jobs(None, limit, false)?
            .into_iter()
            .map(|j| self.public_job(j))
            .collect()
    }
    pub fn submit_job(
        &self,
        operation: &str,
        input: Value,
        request_key: Option<&str>,
    ) -> Result<Job, Fault> {
        if request_key.is_some_and(|k| k.is_empty() || k.len() > 128) {
            return Err(api::input_error("Request keys must be 1..128 bytes"));
        }
        let raw = serde_json::to_vec(&input).map_err(|_| api::input_error("Invalid job input"))?;
        if raw.len() > 256 << 10 {
            return Err(api::input_error("Job input exceeds 256 KiB"));
        }
        let mut digest = Sha256::new();
        digest.update(operation);
        digest.update(b"\0");
        digest.update(&raw);
        let fingerprint = format!("{:x}", digest.finalize());
        let id = uuid::Uuid::new_v4().to_string();
        let mut object = input
            .as_object()
            .cloned()
            .ok_or_else(|| api::input_error("Job input must be an object"))?;
        let mut probe_id = None;
        let mut plan_id = None;
        let mut task_id = None;
        let mut batch_id = None;
        let input = match operation {
            "download" | "download_probe" => {
                let explicit_output = object.contains_key("output");
                let source = if operation == "download" {
                    Some(api::source_from(&mut object)?)
                } else {
                    let id = api::id_from(&mut object)?;
                    self.saved_probe(&id)?;
                    probe_id = Some(id);
                    None
                };
                let mut options: Options = serde_json::from_value(Value::Object(object))
                    .map_err(|_| api::input_error("Invalid job download options"))?;
                options.validate()?;
                options.output = if explicit_output {
                    std::path::absolute(options.output).map_err(|e| Fault::io("job", e))?
                } else {
                    self.store.home.join("jobs").join(&id)
                };
                let mut input = serde_json::to_value(options)
                    .map_err(|_| api::input_error("Cannot serialize job options"))?;
                if let Some(source) = source {
                    input["source"] = json!(source);
                } else {
                    input["id"] = json!(probe_id);
                }
                input
            }
            "execute" | "resume" | "batch.execute" => {
                let id = api::id_from(&mut object)?;
                api::empty(object)?;
                match operation {
                    "execute" => {
                        self.saved_plan(&id)?;
                        plan_id = Some(id.clone());
                    }
                    "resume" => {
                        self.task(&id)?;
                        task_id = Some(id.clone());
                    }
                    _ => {
                        self.batch(&id)?;
                        batch_id = Some(id.clone());
                    }
                }
                json!({"id":id})
            }
            _ => {
                return Err(api::input_error(
                    "Only download, download_probe, execute, resume and batch.execute can be queued",
                ));
            }
        };
        let saved = SavedJob {
            id,
            operation: operation.into(),
            input,
            status: JobStatus::Queued,
            cancel_requested: false,
            attempts: 0,
            probe_id,
            plan_id,
            task_id,
            batch_id,
            result: None,
        };
        let key = request_key.map(|k| format!("{:x}", Sha256::digest(k.as_bytes())));
        self.public_job(self.store.create_job(saved, key.as_deref(), &fingerprint)?)
    }
    pub fn cancel_job(&self, id: &str) -> Result<Job, Fault> {
        self.store.update_job(id, |job| {
            match job.status {
                JobStatus::Queued => {
                    job.cancel_requested = true;
                    job.status = JobStatus::Cancelled;
                }
                JobStatus::Running => job.cancel_requested = true,
                _ => {}
            }
            Ok(())
        })?;
        self.job(id)
    }
    pub fn retry_job(&self, id: &str) -> Result<Job, Fault> {
        self.store.update_job(id, |job| {
            if matches!(job.status, JobStatus::Running | JobStatus::Queued) {
                return Err(Fault::new(
                    "BUSY",
                    "job",
                    "Job is already queued or running",
                ));
            }
            if job.status == JobStatus::Completed {
                return Ok(());
            }
            job.cancel_requested = false;
            job.status = JobStatus::Queued;
            Ok(())
        })?;
        self.job(id)
    }
    async fn execute_job(&self, id: &str, cancel: CancellationToken) -> Result<Value, Fault> {
        let mut job = self.store.job(id)?;
        if matches!(job.operation.as_str(), "download" | "download_probe") {
            if job.probe_id.is_none() {
                let source = job
                    .input
                    .get("source")
                    .cloned()
                    .ok_or_else(|| Fault::new("STATE_ERROR", "job", "Job source is missing"))?;
                let probe =
                    api::call(self, "probe", json!({"source":source}), cancel.clone()).await?;
                let probe_id = probe["id"]
                    .as_str()
                    .ok_or_else(|| Fault::new("STATE_ERROR", "job", "Probe has no ID"))?
                    .to_owned();
                self.store.update_job(id, |job| {
                    job.probe_id = Some(probe_id.clone());
                    Ok(())
                })?;
                job.probe_id = Some(probe_id);
            }
            if job.plan_id.is_none() {
                let mut input = job.input.clone();
                let object = input
                    .as_object_mut()
                    .ok_or_else(|| api::input_error("Invalid saved job options"))?;
                object.remove("source");
                object.remove("url");
                object.insert("id".into(), json!(job.probe_id));
                let plan = api::call(self, "plan", input, cancel.clone()).await?;
                let plan_id = plan["id"]
                    .as_str()
                    .ok_or_else(|| Fault::new("STATE_ERROR", "job", "Plan has no ID"))?
                    .to_owned();
                self.store.update_job(id, |job| {
                    job.plan_id = Some(plan_id.clone());
                    Ok(())
                })?;
                job.plan_id = Some(plan_id);
            }
            api::call(self, "execute", json!({"id":job.plan_id}), cancel).await
        } else {
            api::call(self, &job.operation, job.input, cancel).await
        }
    }
    /// Execute only this explicitly selected durable job, never another queued
    /// job. Shares the worker lease and execution path with the standalone worker.
    pub async fn run_job(&self, id: &str, cancel: CancellationToken) -> Result<Job, Fault> {
        let _lease = self.store.worker_lock()?;
        self.interrupt_abandoned_jobs()?;
        if cancel.is_cancelled() {
            return Err(Fault::cancelled());
        }
        let job = self.store.job(id)?;
        if job.status == JobStatus::Completed {
            return self.job(id);
        }
        self.store.update_job(id, |job| {
            if job.status != JobStatus::Queued {
                return Err(api::input_error("Job is not queued; retry it explicitly"));
            }
            job.status = JobStatus::Running;
            job.attempts += 1;
            Ok(())
        })?;
        self.run_claimed_job(&job, cancel).await?;
        self.job(id)
    }
    /// Explicit crash recovery only. Taking worker.lock proves no live worker
    /// owns the running snapshots; no queued task is executed by this operation.
    pub fn recover_jobs(&self) -> Result<(), Fault> {
        let _lease = self.store.worker_lock()?;
        self.interrupt_abandoned_jobs()
    }
    fn interrupt_abandoned_jobs(&self) -> Result<(), Fault> {
        // Caller owns worker.lock, so no live worker can own these snapshots.
        for job in self.store.jobs(Some("running"), 1000, true)? {
            self.store.update_job(&job.id, |job| {
                if job.status == JobStatus::Running {
                    job.status = JobStatus::Interrupted;
                }
                Ok(())
            })?;
        }
        Ok(())
    }
    async fn run_claimed_job(
        &self,
        job: &SavedJob,
        cancel: CancellationToken,
    ) -> Result<(), Fault> {
        let token = cancel.child_token();
        let execution = self.execute_job(&job.id, token.clone());
        tokio::pin!(execution);
        let result = loop {
            tokio::select! {
             result=&mut execution=>break result,
             _=tokio::time::sleep(std::time::Duration::from_millis(100))=>{
              match self.store.job(&job.id){Ok(snapshot)=>{if snapshot.cancel_requested{token.cancel();}},Err(error)=>{token.cancel();let _=execution.await;return Err(error);}}
             }
            }
        };
        self.store.update_job(&job.id, |job| {
            match result {
                Ok(data) => {
                    job.status = JobStatus::Completed;
                    if job.operation != "batch.execute" {
                        job.task_id = data.get("id").and_then(Value::as_str).map(str::to_owned);
                    } else {
                        job.task_id = None;
                    }
                    job.result =
                        Some(json!({"schema_version":"1", "status":"completed", "data":data}));
                }
                Err(error) => {
                    job.status = if error.code == "CANCELLED" {
                        JobStatus::Paused
                    } else if error.blocked() {
                        JobStatus::Blocked
                    } else {
                        JobStatus::Failed
                    };
                    if error.task_id.is_some() {
                        job.task_id = error.task_id.clone();
                    }
                    let status = if error.blocked() { "blocked" } else { "failed" };
                    job.result =
                        Some(json!({"schema_version":"1", "status":status, "error":error}));
                }
            }
            Ok(())
        })?;
        Ok(())
    }
    pub fn data_dir(&self) -> &std::path::Path {
        &self.store.home
    }
    pub fn worker_running(&self) -> Result<bool, Fault> {
        self.store.service_running()
    }
    pub fn stop_worker(&self) -> Result<Value, Fault> {
        let generation = self.store.optional_document::<String>("worker-instance")?;
        if let Some(id) = generation
            && self.worker_running()?
        {
            self.store.put_document("worker-stop", &id)?;
            return Ok(json!({"stop_requested":true}));
        }
        Ok(json!({"stop_requested":false}))
    }
    pub async fn run_worker(&self, once: bool, cancel: CancellationToken) -> Result<Value, Fault> {
        let _lease = self.store.worker_lock()?;
        if once {
            return self.worker_loop(true, cancel).await;
        }
        let generation = uuid::Uuid::new_v4().to_string();
        self.store.put_document("worker-instance", &generation)?;
        let _service = self.store.service_lock()?;
        let stopping = cancel.child_token();
        let watch = async {
            loop {
                if self
                    .store
                    .optional_document::<String>("worker-stop")?
                    .as_deref()
                    == Some(&generation)
                {
                    return Ok::<(), Fault>(());
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        };
        let work = self.worker_loop(once, stopping.clone());
        tokio::pin!(work);
        tokio::select! {
            v=&mut work=>v,
            r=watch=>{stopping.cancel();let result=work.await;r?;result}
        }
    }
    async fn worker_loop(&self, once: bool, cancel: CancellationToken) -> Result<Value, Fault> {
        self.interrupt_abandoned_jobs()?;
        let mut processed = 0u64;
        let mut last = None;
        loop {
            if cancel.is_cancelled() {
                break;
            }
            let next = self.store.jobs(Some("queued"), 1, true)?.into_iter().next();
            let Some(job) = next else {
                if once {
                    break;
                }
                tokio::select! {_=cancel.cancelled()=>break,_=tokio::time::sleep(std::time::Duration::from_millis(200))=>{}}
                continue;
            };
            let claimed = self.store.update_job(&job.id, |job| {
                if job.status != JobStatus::Queued {
                    return Ok(false);
                }
                job.status = JobStatus::Running;
                job.attempts += 1;
                Ok(true)
            })?;
            if !claimed {
                continue;
            }
            self.run_claimed_job(&job, cancel.child_token()).await?;
            processed += 1;
            last = Some(self.job(&job.id)?);
            if once {
                break;
            }
        }
        Ok(json!({"status":"stopped","processed":processed,"last_job":last}))
    }
}
