use crate::{
    Engine, http, media,
    model::{Entry, Fault, Probe, Source},
};
use std::collections::BTreeMap;
impl Engine {
    /// External resolvers can register any explicitly resolved gallery/file list.
    /// This stores descriptions only; expansion and download remain explicit.
    pub fn register_collection(&self, title: &str, sources: Vec<Source>) -> Result<Probe, Fault> {
        self.register_collection_from(title, sources, None)
    }
    pub(crate) fn register_collection_from(
        &self,
        title: &str,
        sources: Vec<Source>,
        origin: Option<&Source>,
    ) -> Result<Probe, Fault> {
        if sources.is_empty() || sources.len() > 200 {
            return Err(Fault::new(
                "INVALID_ARGUMENT",
                "collection",
                "Provide 1..200 sources; empty is never all",
            ));
        }
        let mut entries = vec![];
        let mut private = BTreeMap::new();
        let thumbnail = sources.first().cloned();
        for (index, source) in sources.iter().enumerate() {
            http::request(&self.client, source)?
                .build()
                .map_err(|e| Fault::network("collection", e))?;
            let id = uuid::Uuid::new_v4().to_string();
            let title = http::safe_name(
                source
                    .name
                    .as_deref()
                    .unwrap_or(&format!("Item {}", index + 1)),
            )?;
            entries.push(Entry {
                id: id.clone(),
                title,
            });
            private.insert(id, source.clone());
        }
        let probe = Probe {
            id: uuid::Uuid::new_v4().to_string(),
            name: http::safe_name(title)?,
            size: None,
            range: false,
            content_type: "application/x-dl-collection".into(),
            etag: None,
            last_modified: None,
            variants: vec![],
            entries,
            preview: true,
        };
        self.store.put_document(
            &format!("media:{}", probe.id),
            &media::Recipe {
                entries: private,
                variants: BTreeMap::new(),
                protocols: BTreeMap::new(),
                thumbnail,
            },
        )?;
        self.store
            .put_probe(&probe, origin.unwrap_or(&sources[0]))?;
        Ok(probe)
    }
}
