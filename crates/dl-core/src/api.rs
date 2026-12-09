//! Shared deterministic JSON interface for frontends and external tools.
use crate::{
    Engine,
    model::{Fault, Source},
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

pub fn describe() -> Value {
    json!({
     "schema_version":"1","transport":"dl api call OPERATION --input FILE or stdin (-)",
     "operations":{
      "download":{"required":["url OR source"],"optional":["output","max_bytes","connections","allow_unknown","quality","variant"],"effect":"resolve, select, transfer, optional merge, verify and publish"},
      "probe":{"required":["url OR source"],"effect":"metadata probe; persists private source"},
      "download_probe":{"required":["id"],"optional":["output","max_bytes","connections","allow_unknown","quality","variant"],"effect":"execute selected probe"},
      "expand":{"required":["id","entry"],"effect":"resolve one selected collection entry"},
      "doctor":{"effect":"check optional executables without installing anything"},
      "plan":{"required":["id"],"options_schema":"options","effect":"validate and persist frozen plan; no payload transfer"},
      "validate":{"alias_of":"plan"},
      "plan.get":{"required":["id"],"effect":"read saved plan"},
      "execute":{"required":["id"],"effect":"execute or resume same plan's bound task"},
      "source.register":{"alias_of":"probe"},
      "workspace.init":{"required":["path"],"effect":"create SDK/docs workspace; never overwrite or execute it"},
      "resume":{"required":["id"],"effect":"resume same task; revalidate origin and output"},
      "task":{"required":["id"],"effect":"read persisted snapshot"},
      "tasks":{"effect":"list persisted snapshots"},"capabilities":{"effect":"discover actual compiled features"}
     },
     "source":{"url":"absolute HTTP(S) URL","name":"optional filename","headers":"optional string map (private)"},
     "schemas":{"source":schemars::schema_for!(Source),"options":schemars::schema_for!(crate::model::Options)},
     "not_an_agent":true
    })
}
fn source_from(object: &mut serde_json::Map<String, Value>) -> Result<Source, Fault> {
    let url = object.remove("url");
    let source = object.remove("source");
    match (url, source) {
        (Some(Value::String(url)), None) => Ok(Source::url(url)),
        (None, Some(source)) => {
            serde_json::from_value(source).map_err(|e| input_error(e.to_string()))
        }
        _ => Err(input_error("Specify exactly one of url or source")),
    }
}
pub fn input_error(message: impl Into<String>) -> Fault {
    Fault::new("INVALID_ARGUMENT", "input", &message.into())
}
fn id_from(object: &mut serde_json::Map<String, Value>) -> Result<String, Fault> {
    object
        .remove("id")
        .and_then(|v| v.as_str().map(str::to_owned))
        .ok_or_else(|| input_error("id is required"))
}
fn empty(object: serde_json::Map<String, Value>) -> Result<(), Fault> {
    if object.is_empty() {
        Ok(())
    } else {
        Err(input_error("Unknown fields for this operation"))
    }
}
pub async fn call(
    engine: &Engine,
    operation: &str,
    input: Value,
    cancel: CancellationToken,
) -> Result<Value, Fault> {
    let mut object = input
        .as_object()
        .cloned()
        .ok_or_else(|| input_error("Input must be an object"))?;
    match operation {
        "download" => {
            let source = source_from(&mut object)?;
            let options = serde_json::from_value(Value::Object(object))
                .map_err(|e| input_error(e.to_string()))?;
            Ok(json!(engine.download(source, options, cancel).await?))
        }
        "probe" | "source.register" => {
            let source = source_from(&mut object)?;
            empty(object)?;
            Ok(json!(engine.probe(source, cancel).await?))
        }
        "plan" | "validate" => {
            let id = id_from(&mut object)?;
            let options = serde_json::from_value(Value::Object(object))
                .map_err(|e| input_error(e.to_string()))?;
            Ok(json!(engine.plan(&id, options)?))
        }
        "plan.get" => {
            let id = id_from(&mut object)?;
            empty(object)?;
            Ok(json!(engine.saved_plan(&id)?))
        }
        "execute" => {
            let id = id_from(&mut object)?;
            empty(object)?;
            Ok(json!(engine.execute(&id, cancel).await?))
        }
        "workspace.init" => {
            let path = object
                .remove("path")
                .and_then(|v| v.as_str().map(str::to_owned))
                .ok_or_else(|| input_error("path is required"))?;
            empty(object)?;
            engine.init_workspace(std::path::Path::new(&path))
        }
        "download_probe" => {
            let id = id_from(&mut object)?;
            let options = serde_json::from_value(Value::Object(object))
                .map_err(|e| input_error(e.to_string()))?;
            Ok(json!(engine.download_probe(&id, options, cancel).await?))
        }
        "expand" => {
            let id = id_from(&mut object)?;
            let entry = object
                .remove("entry")
                .and_then(|v| v.as_str().map(str::to_owned))
                .ok_or_else(|| input_error("entry is required"))?;
            empty(object)?;
            Ok(json!(engine.expand(&id, &entry, cancel).await?))
        }
        "doctor" => {
            empty(object)?;
            Ok(crate::media::doctor(&crate::media::Tools::default(), &cancel).await)
        }
        "resume" => {
            let id = id_from(&mut object)?;
            empty(object)?;
            Ok(json!(engine.resume(&id, cancel).await?))
        }
        "task" => {
            let id = id_from(&mut object)?;
            empty(object)?;
            Ok(json!(engine.task(&id)?))
        }
        "tasks" => {
            empty(object)?;
            Ok(json!(engine.tasks()?))
        }
        "capabilities" => {
            empty(object)?;
            Ok(crate::capabilities())
        }
        _ => Err(input_error("Unknown operation; run dl api describe")),
    }
}
