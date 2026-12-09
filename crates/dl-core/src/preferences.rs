//! Explicit TUI defaults in the same private state owner. Saving these never
//! changes existing immutable plans/jobs or defaults of ordinary CLI/API calls.
use crate::{
    Engine,
    model::{Fault, Options},
};
const KEY: &str = "preferences:tui:v1";
impl Engine {
    pub fn ui_options(&self) -> Result<Option<Options>, Fault> {
        self.store.optional_document(KEY)
    }
    pub fn save_ui_options(&self, mut options: Options) -> Result<Options, Fault> {
        options.validate()?;
        options.output =
            std::path::absolute(options.output).map_err(|e| Fault::io("settings", e))?;
        // A per-resource format ID must not silently affect the next pasted URL.
        options.variant = None;
        self.store.put_document(KEY, &options)?;
        Ok(options)
    }
}
