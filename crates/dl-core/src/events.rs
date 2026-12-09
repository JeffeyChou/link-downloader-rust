//! Redacted durable notifications. Byte progress remains a separate snapshot API.
use crate::{Engine, api, model::Fault};
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub kind: String,
    pub id: String,
    pub status: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Events {
    pub cursor: u64,
    pub events: Vec<Event>,
}
impl Engine {
    pub fn events(&self, after: u64, limit: usize) -> Result<Events, Fault> {
        if after > i64::MAX as u64 || !(1..=1000).contains(&limit) {
            return Err(api::input_error(
                "Event cursor must fit i64; limit must be 1..1000",
            ));
        }
        let events = self.store.events(after, limit)?;
        let cursor = events.last().map_or(after, |e| e.seq);
        Ok(Events { cursor, events })
    }
}
