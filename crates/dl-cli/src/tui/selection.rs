use super::*;
pub(super) fn default_cursor(probe: &Probe, options: &Options) -> usize {
    dl_core::media::select(probe, options)
        .ok()
        .and_then(|v| {
            probe
                .variants
                .iter()
                .position(|candidate| candidate.id == v.id)
        })
        .unwrap_or_else(|| {
            probe
                .variants
                .iter()
                .position(|v| !v.audio_only && v.resolution().unwrap_or(0) <= 1080)
                .unwrap_or(0)
        })
}
pub(super) async fn selected_plan(
    engine: Arc<Engine>,
    view: View,
    mut options: Options,
    cancel: CancellationToken,
) -> Result<BatchPlan, Fault> {
    let ids = if view.probe.content_type == "application/x-dl-collection" {
        if view.selected.is_empty() {
            return Err(Fault::new(
                "SELECTION_REQUIRED",
                "tui",
                "Select at least one entry with Space; empty never means all",
            ));
        }
        options.variant = None;
        let mut ids = vec![];
        for index in view.selected {
            if cancel.is_cancelled() {
                return Err(Fault::cancelled());
            }
            let entry = &view.probe.entries[index];
            ids.push(
                engine
                    .expand(&view.probe.id, &entry.id, cancel.child_token())
                    .await?
                    .id,
            );
        }
        ids
    } else {
        if let Some(variant) = view.probe.variants.get(view.cursor) {
            options.variant = Some(variant.id.clone());
        }
        vec![view.probe.id]
    };
    engine.plan_batch(&ids, options)
}
