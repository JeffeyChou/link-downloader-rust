use crate::{
    Engine,
    model::{Fault, Options, Task},
    planning::Plan,
};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BatchPlan {
    pub id: String,
    pub plans: Vec<Plan>,
    pub max_bytes: u64,
    pub known_bytes: u64,
    pub unknown_items: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BatchResult {
    pub id: String,
    pub status: String,
    pub tasks: Vec<Task>,
    pub charged_bytes: u64,
}
impl Engine {
    pub fn plan_batch(&self, ids: &[String], options: Options) -> Result<BatchPlan, Fault> {
        let _guard = self.store.lock()?;
        options.validate()?;
        if ids.is_empty() {
            return Err(Fault::new(
                "SELECTION_REQUIRED",
                "batch",
                "Empty selection is not all files",
            ));
        }
        if ids.len() > 200
            || ids.iter().collect::<std::collections::BTreeSet<_>>().len() != ids.len()
        {
            return Err(Fault::new(
                "INVALID_ARGUMENT",
                "batch",
                "Select 1..200 unique probe IDs",
            ));
        }
        let mut plans = vec![];
        let mut known = 0u64;
        let mut unknown = 0;
        for id in ids {
            let plan = self.make_plan(id, options.clone())?;
            if let Some(size) = plan.expected_bytes {
                known = known.checked_add(size).ok_or_else(|| {
                    Fault::new("BUDGET_EXCEEDED", "batch", "Combined sizes overflow budget")
                })?;
            } else {
                unknown += 1;
            }
            plans.push(plan);
        }
        if known > options.max_bytes {
            return Err(Fault::new(
                "BUDGET_EXCEEDED",
                "batch",
                "Combined selected files exceed the batch budget",
            ));
        }
        let batch = BatchPlan {
            id: uuid::Uuid::new_v4().to_string(),
            plans,
            max_bytes: options.max_bytes,
            known_bytes: known,
            unknown_items: unknown,
        };
        self.store
            .put_document(&format!("batch:{}", batch.id), &batch)?;
        Ok(batch)
    }
    pub fn batch(&self, id: &str) -> Result<BatchPlan, Fault> {
        let mut batch: BatchPlan = self.store.document(&format!("batch:{id}"))?;
        for plan in &mut batch.plans {
            *plan = self.saved_plan(&plan.id)?;
        }
        Ok(batch)
    }
    pub async fn execute_batch(
        &self,
        id: &str,
        cancel: CancellationToken,
    ) -> Result<BatchResult, Fault> {
        let _guard = self.store.lock()?;
        self.execute_batch_locked(id, cancel)
            .await
            .map_err(|mut fault| {
                fault.batch_id = Some(id.into());
                fault
            })
    }
    async fn execute_batch_locked(
        &self,
        id: &str,
        cancel: CancellationToken,
    ) -> Result<BatchResult, Fault> {
        let batch = self.batch(id)?;
        let mut remaining = batch.max_bytes;
        let mut tasks = vec![];
        for mut plan in batch.plans {
            if cancel.is_cancelled() {
                return Err(Fault::cancelled());
            }
            if plan.task_id.is_none() {
                if remaining == 0 {
                    return Err(Fault::new(
                        "BUDGET_EXCEEDED",
                        "batch",
                        "Batch budget is exhausted; completed files retained",
                    ));
                }
                plan.options.max_bytes = remaining;
                self.store
                    .put_document(&format!("plan:{}", plan.id), &plan)?;
            }
            if let Some(id) = &plan.task_id {
                let mut task = self.store.task(id)?;
                // A caller may have started an individual plan outside this
                // batch. Never retain a larger per-task cap when adopting it.
                if !matches!(task.status, crate::model::Status::Completed) {
                    task.options.max_bytes = task.options.max_bytes.min(remaining);
                    self.store.save_task(&task)?;
                }
            }
            let task = self.execute_locked(&plan.id, cancel.child_token()).await?;
            let output = task.artifacts.iter().map(|a| a.size).sum::<u64>();
            let mut inputs = 0u64;
            for child in &task.children {
                inputs = inputs.saturating_add(
                    self.store
                        .task(child)?
                        .artifacts
                        .iter()
                        .map(|a| a.size)
                        .sum::<u64>(),
                );
            }
            remaining = remaining.checked_sub(output.max(inputs)).ok_or_else(|| {
                Fault::new(
                    "BUDGET_EXCEEDED",
                    "batch",
                    "Verified files exceed remaining batch budget",
                )
            })?;
            tasks.push(task);
        }
        Ok(BatchResult {
            id: id.into(),
            status: "completed".into(),
            tasks,
            charged_bytes: batch.max_bytes - remaining,
        })
    }
}
