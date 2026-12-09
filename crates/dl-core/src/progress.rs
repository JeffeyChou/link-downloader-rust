use crate::{
    Engine,
    model::{Fault, Status},
};
use serde::Serialize;
#[derive(Clone, Debug, Serialize)]
pub struct Progress {
    pub id: String,
    pub status: Status,
    pub durable_bytes: u64,
    pub total_bytes: Option<u64>,
}
impl Engine {
    pub fn progress(&self, id: &str) -> Result<Progress, Fault> {
        let task = self.store.task(id)?;
        let complete_input_set = task.variant.is_none()
            || matches!(task.status, Status::Completed)
            || task.input_count == Some(task.children.len());
        let ids = if task.children.is_empty() {
            vec![task.id.clone()]
        } else {
            task.children.clone()
        };
        let mut done = 0u64;
        let mut total = Some(0u64);
        for id in ids {
            for part in self.store.segments(&id)? {
                done = done.saturating_add(part.done);
                total = total.and_then(|sum| sum.checked_add(part.end?.checked_sub(part.start)?));
            }
        }
        Ok(Progress {
            id: task.id,
            status: task.status,
            durable_bytes: done,
            total_bytes: if complete_input_set { total } else { None },
        })
    }
}
