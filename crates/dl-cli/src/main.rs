use clap::{Args, Parser, Subcommand};
use dl_core::{
    Engine,
    model::{Fault, Options, Source},
};
use serde_json::{Value, json};
use std::{
    io::{self, Read},
    path::PathBuf,
};
use tokio_util::sync::CancellationToken;

#[derive(Parser)]
#[command(
    name = "dl",
    version,
    about = "Rust-native downloader tool. No embedded agent or model."
)]
struct Cli {
    #[arg(long, env = "DL_HOME", global = true)]
    data: Option<PathBuf>,
    /// All output is JSON in this foundation milestone.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    #[command(alias = "get")]
    Download {
        url: String,
        #[command(flatten)]
        options: TransferArgs,
    },
    Probe {
        url: String,
    },
    DownloadProbe {
        id: String,
        #[command(flatten)]
        options: TransferArgs,
    },
    Resume {
        id: String,
    },
    Task {
        id: String,
    },
    Tasks,
    Doctor,
    Expand {
        id: String,
        entry: String,
    },
    Capabilities,
    Api {
        #[command(subcommand)]
        command: Api,
    },
}
#[derive(Subcommand)]
enum Api {
    Describe,
    Call {
        operation: String,
        #[arg(long, default_value = "-")]
        input: String,
    },
}
#[derive(Args)]
struct TransferArgs {
    #[arg(short = 'o', long, default_value = ".")]
    output: PathBuf,
    #[arg(long,default_value_t=dl_core::model::DEFAULT_BUDGET)]
    max_bytes: u64,
    #[arg(long, default_value_t = 8)]
    connections: usize,
    #[arg(long)]
    allow_unknown: bool,
    #[arg(long, default_value="balanced", value_parser=["balanced","small","original","audio"])]
    quality: String,
    #[arg(long)]
    variant: Option<String>,
}
impl From<TransferArgs> for Options {
    fn from(a: TransferArgs) -> Self {
        Self {
            output: a.output,
            max_bytes: a.max_bytes,
            connections: a.connections,
            allow_unknown: a.allow_unknown,
            quality: serde_json::from_value(json!(a.quality)).expect("clap validated quality"),
            variant: a.variant,
        }
    }
}
fn default_home() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_DATA_HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| ".".into()))
                .join(".local/share")
        });
    base.join("downloader-rust")
}
fn describe() -> Value {
    json!({
     "schema_version":"1","transport":"dl api call OPERATION --input FILE or stdin (-)",
     "operations":{
      "download":{"required":["url OR source"],"optional":["output","max_bytes","connections","allow_unknown","quality","variant"],"effect":"resolve, select, transfer, optional merge, verify and publish"},
      "probe":{"required":["url OR source"],"effect":"metadata probe; persists private source"},
      "download_probe":{"required":["id"],"optional":["output","max_bytes","connections","allow_unknown","quality","variant"],"effect":"execute selected probe"},
      "expand":{"required":["id","entry"],"effect":"resolve one selected collection entry"},
      "doctor":{"effect":"check optional executables without installing anything"},
      "resume":{"required":["id"],"effect":"resume same task; revalidate origin and output"},
      "task":{"required":["id"],"effect":"read persisted snapshot"},
      "tasks":{"effect":"list persisted snapshots"},"capabilities":{"effect":"discover actual compiled features"}
     },
     "source":{"url":"absolute HTTP(S) URL","name":"optional filename","headers":"optional string map (private)"},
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
fn input_error(message: impl Into<String>) -> Fault {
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
async fn api(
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
        "probe" => {
            let source = source_from(&mut object)?;
            empty(object)?;
            Ok(json!(engine.probe(source, cancel).await?))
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
            Ok(dl_core::media::doctor(&dl_core::media::Tools::default(), &cancel).await)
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
            Ok(dl_core::capabilities())
        }
        _ => Err(input_error("Unknown operation; run dl api describe")),
    }
}
fn read_input(path: &str) -> Result<Value, Fault> {
    let mut bytes = Vec::new();
    if path == "-" {
        io::stdin()
            .take(2 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| Fault::io("input", e))?;
    } else {
        std::fs::File::open(path)
            .map_err(|e| Fault::io("input", e))?
            .take(2 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| Fault::io("input", e))?;
    }
    if bytes.len() > 2 * 1024 * 1024 {
        return Err(input_error("Request exceeds 2 MiB"));
    }
    serde_json::from_slice(&bytes).map_err(|e| input_error(e.to_string()))
}
#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let cancel = CancellationToken::new();
    let signal = cancel.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        signal.cancel();
    });
    let result = run(cli, cancel).await;
    let (body, code) = match result {
        Ok(data) => (
            json!({"schema_version":"1","status":if data.get("status")==Some(&json!("completed")){"completed"}else{"ok"},"data":data}),
            0,
        ),
        Err(fault) => {
            let code = if fault.code == "CANCELLED" {
                130
            } else if fault.blocked() {
                3
            } else {
                1
            };
            (
                json!({"schema_version":"1","status":if fault.blocked(){"blocked"}else{"failed"},"error":fault}),
                code,
            )
        }
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&body).expect("serializable API response")
    );
    std::process::exit(code);
}
async fn run(cli: Cli, cancel: CancellationToken) -> Result<Value, Fault> {
    match cli.command {
        Command::Capabilities => return Ok(dl_core::capabilities()),
        Command::Api {
            command: Api::Describe,
        } => return Ok(describe()),
        _ => {}
    }
    let engine = Engine::open(cli.data.unwrap_or_else(default_home))?;
    match cli.command {
        Command::Download { url, options } => Ok(json!(
            engine
                .download(Source::url(url), options.into(), cancel)
                .await?
        )),
        Command::Probe { url } => Ok(json!(engine.probe(Source::url(url), cancel).await?)),
        Command::DownloadProbe { id, options } => Ok(json!(
            engine.download_probe(&id, options.into(), cancel).await?
        )),
        Command::Resume { id } => Ok(json!(engine.resume(&id, cancel).await?)),
        Command::Task { id } => Ok(json!(engine.task(&id)?)),
        Command::Tasks => Ok(json!(engine.tasks()?)),
        Command::Doctor => {
            Ok(dl_core::media::doctor(&dl_core::media::Tools::default(), &cancel).await)
        }
        Command::Expand { id, entry } => Ok(json!(engine.expand(&id, &entry, cancel).await?)),
        Command::Api {
            command: Api::Call { operation, input },
        } => api(&engine, &operation, read_input(&input)?, cancel).await,
        _ => unreachable!(),
    }
}
