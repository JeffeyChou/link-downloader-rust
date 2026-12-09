mod tui;
use clap::{Args, Parser, Subcommand};
use dl_core::{
    Engine,
    api::{describe, input_error},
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
    /// Explicit commands return JSON; no command opens the interactive workbench.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Option<Command>,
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
    Tui {
        #[arg(conflicts_with = "probe")]
        url: Option<String>,
        #[arg(long)]
        probe: Option<String>,
        #[command(flatten)]
        options: TransferArgs,
    },
    Preview {
        id: String,
    },
    DownloadProbe {
        id: String,
        #[command(flatten)]
        options: TransferArgs,
    },
    Plan {
        id: String,
        #[command(flatten)]
        options: TransferArgs,
    },
    Execute {
        id: String,
    },
    Workspace {
        #[command(subcommand)]
        command: Workspace,
    },
    Resume {
        id: String,
    },
    Refresh {
        id: String,
    },
    Task {
        id: String,
    },
    Tasks,
    Events {
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 100)]
        limit: usize,
    },
    Jobs {
        #[command(subcommand)]
        command: Jobs,
    },
    Worker {
        #[arg(long)]
        once: bool,
    },
    Account {
        #[command(subcommand)]
        command: Account,
    },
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
enum Account {
    Login {
        site: String,
    },
    Status {
        site: String,
    },
    Import {
        site: String,
        #[arg(long, default_value = "-")]
        input: String,
    },
    Clear {
        site: String,
    },
}
#[derive(Subcommand)]
enum Jobs {
    Submit {
        operation: String,
        #[arg(long, default_value = "-")]
        input: String,
        #[arg(long)]
        request_key: Option<String>,
    },
    Get {
        id: String,
    },
    List {
        #[arg(long, default_value_t = 100)]
        limit: usize,
    },
    Cancel {
        id: String,
    },
    Retry {
        id: String,
    },
}
#[derive(Subcommand)]
enum Workspace {
    Init { directory: PathBuf },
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
async fn shutdown_signal() {
    let control_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    {
        let terminate = async {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut signal) => {
                    if signal.recv().await.is_none() {
                        std::future::pending::<()>().await;
                    }
                }
                Err(_) => std::future::pending::<()>().await,
            }
        };
        tokio::select! { _=control_c=>{}, _=terminate=>{} }
    }
    #[cfg(windows)]
    {
        let control_break = async {
            match tokio::signal::windows::ctrl_break() {
                Ok(mut signal) => {
                    if signal.recv().await.is_none() {
                        std::future::pending::<()>().await;
                    }
                }
                Err(_) => std::future::pending::<()>().await,
            }
        };
        tokio::select! { _=control_c=>{}, _=control_break=>{} }
    }
    #[cfg(not(any(unix, windows)))]
    control_c.await;
}
#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let cancel = CancellationToken::new();
    let signal = cancel.clone();
    tokio::spawn(async move {
        shutdown_signal().await;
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
    let Some(command) = cli.command else {
        let engine = Engine::open(cli.data.unwrap_or_else(default_home))?;
        let options = engine.ui_options()?.unwrap_or_default();
        return tui::run(engine, None, None, options, cancel).await;
    };
    match command {
        Command::Capabilities => return Ok(dl_core::capabilities()),
        Command::Api {
            command: Api::Describe,
        } => return Ok(describe()),
        _ => {}
    }
    let engine = Engine::open(cli.data.unwrap_or_else(default_home))?;
    match command {
        Command::Download { url, options } => Ok(json!(
            engine
                .download(Source::url(url), options.into(), cancel)
                .await?
        )),
        Command::Probe { url } => Ok(json!(engine.probe(Source::url(url), cancel).await?)),
        Command::Preview { id } => Ok(json!(engine.preview(&id, cancel).await?)),
        Command::Tui {
            url,
            probe,
            options,
        } => tui::run(engine, url, probe, options.into(), cancel).await,
        Command::DownloadProbe { id, options } => Ok(json!(
            engine.download_probe(&id, options.into(), cancel).await?
        )),
        Command::Plan { id, options } => Ok(json!(engine.plan(&id, options.into())?)),
        Command::Execute { id } => Ok(json!(engine.execute(&id, cancel).await?)),
        Command::Workspace {
            command: Workspace::Init { directory },
        } => engine.init_workspace(&directory),
        Command::Resume { id } => Ok(json!(engine.resume(&id, cancel).await?)),
        Command::Refresh { id } => Ok(json!(engine.refresh_source(&id, cancel).await?)),
        Command::Task { id } => Ok(json!(engine.task(&id)?)),
        Command::Worker { once } => engine.run_worker(once, cancel).await,
        Command::Events { after, limit } => Ok(json!(engine.events(after, limit)?)),
        Command::Jobs { command } => match command {
            Jobs::Submit {
                operation,
                input,
                request_key,
            } => Ok(json!(engine.submit_job(
                &operation,
                read_input(&input)?,
                request_key.as_deref()
            )?)),
            Jobs::Get { id } => Ok(json!(engine.job(&id)?)),
            Jobs::List { limit } => Ok(json!(engine.jobs(limit)?)),
            Jobs::Cancel { id } => Ok(json!(engine.cancel_job(&id)?)),
            Jobs::Retry { id } => Ok(json!(engine.retry_job(&id)?)),
        },
        Command::Account { command } => match command {
            Account::Login { site } | Account::Status { site } => engine.site_session_status(&site),
            Account::Clear { site } => engine.clear_site_session(&site),
            Account::Import { site, input } => {
                let cookies = serde_json::from_value(read_input(&input)?).map_err(|_| {
                    input_error("Expected an array of scoped cookies; values are not echoed")
                })?;
                engine.import_site_session(&site, cookies)
            }
        },
        Command::Tasks => Ok(json!(engine.tasks()?)),
        Command::Doctor => {
            Ok(dl_core::media::doctor(&dl_core::media::Tools::default(), &cancel).await)
        }
        Command::Expand { id, entry } => Ok(json!(engine.expand(&id, &entry, cancel).await?)),
        Command::Api {
            command: Api::Call { operation, input },
        } => dl_core::api::call(&engine, &operation, read_input(&input)?, cancel).await,
        _ => unreachable!(),
    }
}
