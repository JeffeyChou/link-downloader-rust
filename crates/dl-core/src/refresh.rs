use crate::{
    Engine, check_source, http, media,
    model::{Fault, Probe, Source, Status, Task},
};
use tokio_util::sync::CancellationToken;
#[derive(PartialEq)]
struct SourceIdentity {
    origin: String,
    path: String,
    query: Vec<(String, String)>,
}
fn identity(source: &Source) -> Result<SourceIdentity, Fault> {
    let url = reqwest::Url::parse(&source.url)
        .map_err(|_| Fault::new("INVALID_URL", "refresh", "Invalid replacement URL"))?;
    let query = url
        .query_pairs()
        .filter(|(key, _)| {
            !matches!(
                key.to_ascii_lowercase().as_str(),
                "token"
                    | "sign"
                    | "sig"
                    | "signature"
                    | "expires"
                    | "expire"
                    | "deadline"
                    | "auth_key"
                    | "wstime"
                    | "wssecret"
                    | "x-amz-signature"
                    | "x-amz-date"
                    | "x-amz-expires"
                    | "x-amz-credential"
                    | "x-amz-security-token"
                    | "x-amz-signedheaders"
                    | "x-goog-signature"
                    | "x-goog-date"
                    | "x-goog-expires"
                    | "x-goog-credential"
                    | "x-goog-signedheaders"
            )
        })
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    Ok(SourceIdentity {
        origin: url.origin().ascii_serialization(),
        path: url.path().into(),
        query,
    })
}
pub(crate) fn same_location(old: &Source, new: &Source) -> Result<(), Fault> {
    if identity(old)? != identity(new)? {
        return Err(Fault::new(
            "SOURCE_CHANGED",
            "refresh",
            "Origin/path/non-signature parameters changed; create a new task instead of reusing bytes",
        ));
    }
    Ok(())
}
impl Engine {
    async fn checked_replacement(
        &self,
        task: &Task,
        source: Source,
        cancel: &CancellationToken,
    ) -> Result<(Probe, Source), Fault> {
        let (old, previous) = self.store.probe(&task.probe_id)?;
        same_location(&previous, &source)?;
        let fresh = http::inspect(&self.client, &source, cancel).await?;
        check_source(&old, &fresh)?;
        let has_bytes = matches!(task.status, Status::Completed)
            || self.store.segments(&task.id)?.iter().any(|s| s.done > 0);
        if has_bytes && old.etag.is_none() {
            return Err(Fault::new(
                "SOURCE_UNVERIFIABLE",
                "refresh",
                "Replacing a source with retained bytes requires an unchanged strong ETag; create a new task",
            ));
        }
        Ok((old, source))
    }
    pub async fn replace_source(
        &self,
        id: &str,
        source: Source,
        cancel: CancellationToken,
    ) -> Result<Task, Fault> {
        let _guard = self.store.lock()?;
        let task = self.store.task(id)?;
        if task.variant.is_some() || matches!(task.status, Status::Completed | Status::Finalizing) {
            return Err(Fault::new(
                "INVALID_STATE",
                "refresh",
                "Replace only an unfinished native HTTP task; use source.refresh for a media parent",
            ));
        }
        let replacement = self
            .checked_replacement(&task, source, &cancel)
            .await
            .map_err(|mut error| {
                error.task_id = Some(id.into());
                error
            })?;
        self.store.replace_sources(&[replacement], None)?;
        Ok(task)
    }
    pub async fn refresh_source(&self, id: &str, cancel: CancellationToken) -> Result<Task, Fault> {
        let _guard = self.store.lock()?;
        let task = self.store.task(id)?;
        let result = async {
            if matches!(task.status, Status::Completed | Status::Finalizing) {
                return Err(Fault::new(
                    "INVALID_STATE",
                    "refresh",
                    "Completed/finalizing tasks do not need a source refresh",
                ));
            }
            if let Some(source) = self.refreshed_cloud_source(&task.probe_id, &cancel).await? {
                let replacement = self.checked_replacement(&task, source, &cancel).await?;
                self.store.replace_sources(&[replacement], None)
            } else {
                self.refresh_media(&task, &cancel).await
            }
        }
        .await;
        result.map_err(|mut error| {
            error.task_id = Some(id.into());
            error.probe_id = Some(task.probe_id.clone());
            error
        })?;
        Ok(task)
    }
    async fn refresh_media(&self, task: &Task, cancel: &CancellationToken) -> Result<(), Fault> {
        let selected = task.variant.as_ref().ok_or_else(|| {
            Fault::new(
                "INVALID_STATE",
                "refresh",
                "Native HTTP source refresh needs an externally resolved source.replace input",
            )
        })?;
        if matches!(task.status, Status::Completed | Status::Finalizing) {
            return Err(Fault::new(
                "INVALID_STATE",
                "refresh",
                "Completed/finalizing tasks do not need a source refresh",
            ));
        }
        let (probe, original) = self.store.probe(&task.probe_id)?;
        if probe
            .variants
            .iter()
            .any(|v| &v.id == selected && v.transport == "hls")
        {
            return Err(Fault::new(
                "UNSUPPORTED_TRANSPORT",
                "refresh",
                "HLS playlist refresh is not implemented; individual native fragment sources can be replaced explicitly",
            ));
        }
        let key = format!("media:{}", task.probe_id);
        let mut recipe: media::Recipe = self.store.document(&key)?;
        let (fresh, fresh_recipe) = if let Some(site) = crate::sites::classify(&original.url)? {
            let fresh = self.inspect_site(site, &original, cancel).await?;
            let recipe = self.store.document(&format!("media:{}", fresh.id))?;
            (fresh, recipe)
        } else {
            media::inspect(self, &original, cancel).await?
        };
        if !fresh
            .variants
            .iter()
            .any(|v| &v.id == selected && v.native_http)
        {
            return Err(Fault::new(
                "SOURCE_CHANGED",
                "refresh",
                "Exact selected HTTP format no longer exists",
            ));
        }
        let sources = fresh_recipe.variants.get(selected).ok_or_else(|| {
            Fault::new(
                "STATE_ERROR",
                "refresh",
                "Fresh recipe is missing its selected format",
            )
        })?;
        let previous = recipe
            .variants
            .get(selected)
            .ok_or_else(|| Fault::new("STATE_ERROR", "refresh", "Original recipe is missing"))?;
        if sources.len() != previous.len() || task.children.len() > sources.len() {
            return Err(Fault::new(
                "SOURCE_CHANGED",
                "refresh",
                "Track layout changed",
            ));
        }
        let mut replacements = vec![];
        for (index, source) in sources.iter().enumerate() {
            same_location(&previous[index], source)?;
            if let Some(id) = task.children.get(index) {
                replacements.push(
                    self.checked_replacement(&self.store.task(id)?, source.clone(), cancel)
                        .await?,
                );
            }
        }
        recipe.variants.insert(selected.clone(), sources.clone());
        self.store
            .replace_sources(&replacements, Some((&key, &recipe)))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signatures_are_not_resource_keys() {
        let a = Source::url("https://x/file?id=1&token=old".into());
        assert!(same_location(&a, &Source::url("https://x/file?id=1&token=new".into())).is_ok());
        for url in [
            "https://x/file?id=2&token=new",
            "https://y/file?id=1",
            "https://x/other?id=1",
        ] {
            assert!(same_location(&a, &Source::url(url.into())).is_err());
        }
    }
}
