//! Shared deterministic JSON interface for frontends and external tools.
use crate::{
    Engine,
    model::{Fault, Source},
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

pub fn describe() -> Value {
    let mut description = json!({
     "schema_version":"1","transport":"dl api call OPERATION --input FILE or stdin (-)",
     "operations":{
      "download":{"required":["url OR source"],"optional":["output","max_bytes","connections","allow_unknown","quality","variant"],"effect":"resolve, select, transfer, optional merge, verify and publish"},
      "probe":{"required":["url OR source"],"effect":"metadata probe; persists private source"},
      "account.login":{"required":["site"],"effect":"return official login URL and instructions; never automatically open a browser"},
      "account.status":{"required":["site"],"effect":"read redacted scoped-session metadata; does not claim the session is authenticated"},
      "account.import":{"required":["site","cookies"],"effect":"atomically replace this site's private cookie snapshot; no global extractor headers"},
      "account.clear":{"required":["site"],"effect":"logically remove the local cookie snapshot, not secure erasure or remote logout"},
      "download_probe":{"required":["id"],"optional":["output","max_bytes","connections","allow_unknown","quality","variant"],"effect":"execute selected probe"},
      "expand":{"required":["id","entry"],"effect":"resolve one selected collection entry"},
      "probe.get":{"required":["id"],"effect":"read public metadata"},
      "preview":{"required":["id"],"effect":"fetch bounded image thumbnail; return private local cache path"},
      "collection.register":{"required":["title","sources"],"effect":"register an explicitly resolved file/image collection"},
      "batch.plan":{"required":["ids"],"options_schema":"options","effect":"plan explicit selection under a shared budget"},
      "batch.get":{"required":["id"],"effect":"read current batch/plan bindings"},
      "batch.execute":{"required":["id"],"effect":"execute/resume selection under shared actual-byte budget"},
      "doctor":{"effect":"check optional executables without installing anything"},
      "plan":{"required":["id"],"options_schema":"options","effect":"validate and persist frozen plan; no payload transfer"},
      "validate":{"alias_of":"plan"},
      "plan.get":{"required":["id"],"effect":"read saved plan"},
      "execute":{"required":["id"],"effect":"execute or resume same plan's bound task"},
      "source.register":{"alias_of":"probe"},
      "source.replace":{"required":["id","url OR source"],"effect":"verify and atomically replace an unfinished HTTP task source; no payload transfer"},
      "source.refresh":{"required":["id"],"effect":"re-extract exact HTTP media variant and verify retained input validators; no payload transfer"},
      "workspace.init":{"required":["path"],"effect":"create SDK/docs workspace; never overwrite or execute it"},
      "resume":{"required":["id"],"effect":"resume same task; revalidate origin and output"},
      "task":{"required":["id"],"effect":"read persisted snapshot"},
      "progress":{"required":["id"],"effect":"read durable segment/child checkpoints"},
      "events":{"optional":["after","limit"],"effect":"read redacted committed task/job notifications after a cursor"},
      "job.submit":{"required":["operation","input"],"optional":["request_key"],"effect":"persist an optional worker job; does not start a worker or transfer"},
      "job.get":{"required":["id"],"effect":"read redacted queue snapshot and durable bindings"},
      "jobs":{"optional":["limit"],"effect":"list up to 100 recent queue snapshots"},
      "job.cancel":{"required":["id"],"effect":"cancel queued work or request active checkpoint cancellation"},
      "job.retry":{"required":["id"],"effect":"explicitly requeue with original plan/task bindings"},
      "tasks":{"effect":"list persisted snapshots"},"capabilities":{"effect":"discover actual compiled features"}
     },
     "source":{"url":"absolute HTTP(S) URL, or one supported site link inside share text","name":"optional filename","headers":"optional string map (private); dedicated sites use account.import instead"},
     "schemas":{"source":schemars::schema_for!(Source),"options":schemars::schema_for!(crate::model::Options),"session_cookie":schemars::schema_for!(crate::sites::session::SessionCookie),"site":{"type":"string","enum":["douyin","xiaohongshu","wechat"]}},
     "accounts":{"cookie_count":{"minimum":1,"maximum":200},"remote_login_validated":false,"docs":"docs/sites.md"},
     "not_an_agent":true
    });
    let additional = json!({
    "settings.get":{"effect":"read explicitly saved TUI defaults, not task/job options"},
    "settings.set":{"options_schema":"options","effect":"save validated TUI defaults with absolute output; never alter plans/jobs"},
    "job.run":{"required":["id"],"effect":"explicitly run only this queued job under the shared worker lease"},
    "jobs.recover":{"effect":"mark abandoned running jobs interrupted after acquiring worker lease; never execute jobs"}
    });
    description["operations"]
        .as_object_mut()
        .expect("operations object")
        .extend(additional.as_object().expect("operations object").clone());
    description
}
pub(crate) fn source_from(object: &mut serde_json::Map<String, Value>) -> Result<Source, Fault> {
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
pub(crate) fn id_from(object: &mut serde_json::Map<String, Value>) -> Result<String, Fault> {
    object
        .remove("id")
        .and_then(|v| v.as_str().map(str::to_owned))
        .ok_or_else(|| input_error("id is required"))
}
pub(crate) fn empty(object: serde_json::Map<String, Value>) -> Result<(), Fault> {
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
        "settings.get" => {
            empty(object)?;
            Ok(json!({"options":engine.ui_options()?}))
        }
        "settings.set" => {
            let options = serde_json::from_value(Value::Object(object))
                .map_err(|_| input_error("Invalid TUI settings"))?;
            Ok(json!({"options":engine.save_ui_options(options)?}))
        }
        "account.login" | "account.status" | "account.import" | "account.clear" => {
            let site = object
                .remove("site")
                .and_then(|v| v.as_str().map(str::to_owned))
                .ok_or_else(|| input_error("site is required"))?;
            if operation == "account.import" {
                let cookies = serde_json::from_value(
                    object
                        .remove("cookies")
                        .ok_or_else(|| input_error("cookies is required"))?,
                )
                .map_err(|_| input_error("Invalid scoped cookie input; values are not echoed"))?;
                empty(object)?;
                engine.import_site_session(&site, cookies)
            } else {
                empty(object)?;
                if operation == "account.clear" {
                    engine.clear_site_session(&site)
                } else {
                    engine.site_session_status(&site)
                }
            }
        }
        "events" => {
            let after: u64 = serde_json::from_value(object.remove("after").unwrap_or(json!(0)))
                .map_err(|_| input_error("after must be an unsigned integer"))?;
            let limit: usize = serde_json::from_value(object.remove("limit").unwrap_or(json!(100)))
                .map_err(|_| input_error("limit must be an integer"))?;
            empty(object)?;
            Ok(json!(engine.events(after, limit)?))
        }
        "job.submit" => {
            let operation = object
                .remove("operation")
                .and_then(|v| v.as_str().map(str::to_owned))
                .ok_or_else(|| input_error("operation is required"))?;
            let input = object
                .remove("input")
                .ok_or_else(|| input_error("input is required"))?;
            let key: Option<String> =
                serde_json::from_value(object.remove("request_key").unwrap_or(Value::Null))
                    .map_err(|_| input_error("request_key must be a string"))?;
            empty(object)?;
            Ok(json!(engine.submit_job(
                &operation,
                input,
                key.as_deref()
            )?))
        }
        "job.run" => {
            let id = id_from(&mut object)?;
            empty(object)?;
            // Jobs cannot contain job.run; boxing breaks the static dispatch
            // type cycle, not an unbounded runtime recursion.
            Ok(json!(Box::pin(engine.run_job(&id, cancel)).await?))
        }
        "jobs.recover" => {
            empty(object)?;
            engine.recover_jobs()?;
            Ok(json!({"status":"recovered","execution_started":false}))
        }
        "job.get" | "job.cancel" | "job.retry" => {
            let id = id_from(&mut object)?;
            empty(object)?;
            Ok(json!(match operation {
                "job.get" => engine.job(&id)?,
                "job.cancel" => engine.cancel_job(&id)?,
                _ => engine.retry_job(&id)?,
            }))
        }
        "jobs" => {
            let limit: usize = serde_json::from_value(object.remove("limit").unwrap_or(json!(100)))
                .map_err(|_| input_error("limit must be an integer"))?;
            empty(object)?;
            Ok(json!(engine.jobs(limit)?))
        }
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
        "probe.get" => {
            let id = id_from(&mut object)?;
            empty(object)?;
            Ok(json!(engine.saved_probe(&id)?))
        }
        "preview" => {
            let id = id_from(&mut object)?;
            empty(object)?;
            Ok(json!(engine.preview(&id, cancel).await?))
        }
        "source.replace" => {
            let id = id_from(&mut object)?;
            let source = source_from(&mut object)?;
            empty(object)?;
            Ok(json!(engine.replace_source(&id, source, cancel).await?))
        }
        "source.refresh" => {
            let id = id_from(&mut object)?;
            empty(object)?;
            Ok(json!(engine.refresh_source(&id, cancel).await?))
        }
        "collection.register" => {
            let title = object
                .remove("title")
                .and_then(|v| v.as_str().map(str::to_owned))
                .ok_or_else(|| input_error("title is required"))?;
            let sources = serde_json::from_value(
                object
                    .remove("sources")
                    .ok_or_else(|| input_error("sources are required"))?,
            )
            .map_err(|e| input_error(e.to_string()))?;
            empty(object)?;
            Ok(json!(engine.register_collection(&title, sources)?))
        }
        "batch.plan" => {
            let ids = serde_json::from_value::<Vec<String>>(
                object
                    .remove("ids")
                    .ok_or_else(|| input_error("ids are required"))?,
            )
            .map_err(|e| input_error(e.to_string()))?;
            let options = serde_json::from_value(Value::Object(object))
                .map_err(|e| input_error(e.to_string()))?;
            Ok(json!(engine.plan_batch(&ids, options)?))
        }
        "batch.get" => {
            let id = id_from(&mut object)?;
            empty(object)?;
            Ok(json!(engine.batch(&id)?))
        }
        "batch.execute" => {
            let id = id_from(&mut object)?;
            empty(object)?;
            Ok(json!(engine.execute_batch(&id, cancel).await?))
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
        "progress" => {
            let id = id_from(&mut object)?;
            empty(object)?;
            Ok(json!(engine.progress(&id)?))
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
