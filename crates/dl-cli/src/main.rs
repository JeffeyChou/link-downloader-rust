mod bridge_cloud;
mod bridge_login;
mod bridge_video;
mod desktop;
mod gopeed_setup;
mod human;
mod installer;
mod login;
mod maintenance;
mod serve;
mod tui;
mod workers;
use clap::{
    Args, CommandFactory, FromArgMatches, Parser, Subcommand, error::ErrorKind, parser::ValueSource,
};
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

const AFTER_HELP: &str = "\
Examples:
  dl 'https://www.youtube.com/watch?v=VIDEO_ID'
  dl 'https://example.org/file.zip' -o ~/Downloads
  dl 'https://www.youtube.com/watch?v=VIDEO_ID' -q audio
  dl 'magnet:?xt=urn:btih:…' --files 0,2
  dl ./ubuntu.iso.torrent -o ~/Downloads --max-bytes 8G
  dl resume TASK_ID

Video sites such as YouTube need yt-dlp (and ffmpeg to merge video+audio).
Run `dl doctor` to check them. Scripts and agents: add --json, or see
`dl api describe` and docs/api.md for the full JSON interface.";

#[derive(Parser)]
#[command(
    name = "dl",
    version,
    about = "Download files, cloud shares, videos, HLS streams and torrents.",
    after_help = AFTER_HELP
)]
struct Cli {
    #[arg(long, env = "DL_HOME", global = true, hide = true)]
    data: Option<PathBuf>,
    /// Print one machine-readable JSON result instead of progress and text.
    #[arg(long, global = true)]
    json: bool,
    /// Link to download (same as `dl get URL`).
    url: Option<String>,
    #[command(flatten)]
    options: TransferArgs,
    #[command(subcommand)]
    command: Option<Command>,
}
#[derive(Subcommand)]
enum Command {
    /// Download a link.
    #[command(alias = "download")]
    Get {
        url: String,
        #[command(flatten)]
        options: TransferArgs,
    },
    /// Continue an interrupted download by its task ID.
    Resume { id: String },
    /// List downloads and their task IDs.
    Tasks,
    /// Check optional tools (yt-dlp, ffmpeg).
    Doctor,
    /// Pair a local Gopeed extension and manage its background companion.
    Gopeed {
        #[command(subcommand)]
        command: GopeedControl,
    },
    /// Run the local bridge used by the Gopeed extension (loopback only).
    Serve {
        #[arg(long, default_value_t = serve::DEFAULT_PORT)]
        port: u16,
    },
    /// Scan the provider QR, or open an isolated login browser with --browser.
    Login(Login),
    /// Browse cloud directories, select files and manage background downloads.
    Tui {
        #[arg(long)]
        url: Option<String>,
        #[arg(long, default_value = "")]
        password: String,
        #[arg(short = 'o', long, default_value = ".")]
        output: PathBuf,
    },
    /// Browse and download cloud shares.
    Pan {
        #[command(subcommand)]
        command: Pan,
    },
    /// Manage provider logins.
    Account {
        #[command(subcommand)]
        command: Account,
    },
    // Composable JSON commands for scripts and external agents. Hidden from
    // the short help; documented in docs/api.md.
    #[command(hide = true)]
    Probe { url: String },
    #[command(hide = true)]
    Preview { id: String },
    #[command(hide = true)]
    DownloadProbe {
        id: String,
        #[command(flatten)]
        options: TransferArgs,
    },
    #[command(hide = true)]
    Plan {
        id: String,
        #[command(flatten)]
        options: TransferArgs,
    },
    #[command(hide = true)]
    Execute { id: String },
    #[command(hide = true)]
    Workspace {
        #[command(subcommand)]
        command: Workspace,
    },
    #[command(hide = true)]
    Refresh { id: String },
    #[command(hide = true)]
    Task { id: String },
    #[command(hide = true)]
    Events {
        #[arg(long, default_value_t = 0)]
        after: u64,
        #[arg(long, default_value_t = 100)]
        limit: usize,
    },
    #[command(hide = true)]
    Jobs {
        #[command(subcommand)]
        command: Jobs,
    },
    /// Run or control the durable download worker.
    Worker {
        #[command(subcommand)]
        control: Option<WorkerControl>,
        #[arg(long)]
        once: bool,
    },
    #[command(hide = true)]
    Expand { id: String, entry: String },
    #[command(hide = true)]
    Capabilities,
    #[command(hide = true)]
    Api {
        #[command(subcommand)]
        command: Api,
    },
}
#[derive(Args)]
struct Login {
    /// Store this Quark login under its own local alias.
    #[arg(long)]
    account: Option<String>,
    /// quark, baidu, 123, bilibili, douyin, xiaohongshu, wechat, youtube, x or instagram
    site: String,
    #[arg(long)]
    browser: bool,
    #[arg(long)]
    browser_path: Option<PathBuf>,
    /// Write only the QR image to a new PNG file for display by a frontend.
    #[arg(long, conflicts_with = "browser")]
    qr_file: Option<PathBuf>,
}
#[derive(Args)]
struct Share {
    url: String,
    #[arg(short = 'p', long, default_value = "")]
    password: String,
    #[arg(long, default_value = "0")]
    parent: String,
}
impl From<Share> for dl_core::pan::ShareRequest {
    fn from(s: Share) -> Self {
        Self {
            url: normalize_url(s.url),
            password: s.password,
            parent: s.parent,
        }
    }
}
#[derive(Subcommand)]
enum Pan {
    /// List a share directory. Pass a directory ID using --parent to browse it.
    #[command(alias = "ls")]
    List(Share),
    /// Download a directory tree under one budget, preserving subdirectories.
    Folder {
        #[command(flatten)]
        share: Share,
        #[arg(long)]
        include: Vec<String>,
        #[arg(long)]
        exclude: Vec<String>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        plan_only: bool,
        #[arg(long)]
        allow_save: bool,
        #[arg(long, default_value = "0")]
        destination: String,
        #[command(flatten)]
        options: TransferArgs,
    },
    /// Download one listed file. Quark requires consent to retain a cloud copy.
    Download {
        #[command(flatten)]
        share: Share,
        #[arg(long)]
        file_id: String,
        /// Queue the resolved file for the existing worker.
        #[arg(long)]
        enqueue: bool,
        #[arg(long)]
        allow_save: bool,
        #[arg(long, default_value = "0")]
        destination: String,
        #[command(flatten)]
        options: TransferArgs,
    },
}
#[derive(Subcommand)]
enum Account {
    Login(Login),
    /// List local Quark profiles with the active profile and last known membership.
    List {
        site: String,
    },
    /// Select the Quark profile used for new downloads.
    #[command(alias = "switch")]
    Use {
        site: String,
        name: String,
    },
    /// Verify a provider login and show available membership information.
    Check {
        site: String,
        #[arg(long)]
        account: Option<String>,
    },
    Status {
        site: String,
        #[arg(long)]
        account: Option<String>,
    },
    Import {
        site: String,
        #[arg(long)]
        account: Option<String>,
        #[arg(long, default_value = "-")]
        input: String,
    },
    Clear {
        site: String,
        #[arg(long)]
        account: Option<String>,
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
enum GopeedControl {
    /// Check the paired companion, local Quark profiles and last completion.
    Status {
        #[arg(long,default_value_t=serve::DEFAULT_PORT)]
        port: u16,
    },
    /// Fetch verified missing media tools and Gopeed Desktop.
    Dependencies {
        #[arg(long)]
        media_only: bool,
    },
    /// Check GitHub and fetch the newer native installer when available.
    Update {
        #[arg(long)]
        check: bool,
        #[arg(long)]
        no_open: bool,
    },
    /// Remove this port's installed companion, pairing and login item. Keep user data.
    Uninstall {
        /// Stop the paired service after finishing all downloads.
        #[arg(long)]
        stop: bool,
        #[arg(long,default_value_t=serve::DEFAULT_PORT)]
        port: u16,
    },
    /// Install a private copy, start it and ask Gopeed Desktop to load the paired extension.
    Install {
        /// Also start the service at desktop login.
        #[arg(long)]
        at_login: bool,
        /// Install missing dependencies (unless --no-open) and prompt about startup.
        #[arg(long, conflicts_with_all = ["at_login", "json"])]
        interactive: bool,
        /// Install missing Gopeed Desktop, yt-dlp and FFmpeg before pairing.
        #[arg(long)]
        with_deps: bool,
        /// Stop the existing companion and remove the old managed login item.
        #[arg(long)]
        replace: bool,
        /// Prepare the installation without opening a desktop app.
        #[arg(long)]
        no_open: bool,
        #[arg(long,default_value_t=serve::DEFAULT_PORT)]
        port: u16,
    },
    /// Start the companion and generate a private extension folder with pairing configured.
    Setup {
        /// Start the helper at desktop login.
        #[arg(long)]
        at_login: bool,
        #[arg(long,default_value_t=serve::DEFAULT_PORT)]
        port: u16,
    },
    /// Remove the login item for this profile.
    DisableAutostart {
        #[arg(long,default_value_t=serve::DEFAULT_PORT)]
        port: u16,
    },
    /// Stop the companion for this data directory.
    Stop {
        #[arg(long,default_value_t=serve::DEFAULT_PORT)]
        port: u16,
    },
}
#[derive(Subcommand)]
enum WorkerControl {
    Start,
    Status,
    Stop,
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
    /// Output directory.
    #[arg(short = 'o', long, default_value = ".")]
    output: PathBuf,
    /// Quality for video sites.
    #[arg(short = 'q', long, default_value="balanced", value_parser=["balanced","small","original","audio"])]
    quality: String,
    /// Size cap, e.g. 500M, 4G or plain bytes.
    #[arg(long, value_parser = parse_size, default_value = "1G")]
    max_bytes: u64,
    /// Allow sources whose size is unknown in advance (the cap still applies).
    #[arg(long)]
    allow_unknown: bool,
    /// Parallel connections for one file.
    #[arg(long, default_value_t = 8)]
    connections: usize,
    /// Exact format ID from `dl probe` (overrides --quality).
    #[arg(long, hide = true)]
    variant: Option<String>,
    /// Torrent only: numbers of the files to download, e.g. 0,3 (default: all).
    #[arg(long, value_delimiter = ',')]
    files: Option<Vec<usize>>,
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
            files: a.files,
        }
    }
}
/// Plain bytes, or a binary K/M/G/T suffix with optional `B`/`iB`.
fn parse_size(text: &str) -> Result<u64, String> {
    let lower = text.trim().to_ascii_lowercase();
    let lower = lower
        .strip_suffix("ib")
        .or_else(|| lower.strip_suffix('b'))
        .unwrap_or(&lower);
    let (digits, shift) = match lower.char_indices().last() {
        Some((i, 'k')) => (&lower[..i], 10),
        Some((i, 'm')) => (&lower[..i], 20),
        Some((i, 'g')) => (&lower[..i], 30),
        Some((i, 't')) => (&lower[..i], 40),
        _ => (lower, 0),
    };
    let value: u64 = digits
        .trim()
        .parse()
        .map_err(|_| format!("expected a size like 500M or 4G, got {text:?}"))?;
    value
        .checked_mul(1u64 << shift)
        .ok_or_else(|| "size is too large".into())
}
/// Accept a pasted `www.example.org/...` link without a scheme. Share text
/// (with spaces) and anything that already names a scheme pass unchanged.
fn normalize_url(url: String) -> String {
    let trimmed = url.trim();
    let local = std::path::Path::new(trimmed);
    if trimmed.to_ascii_lowercase().ends_with(".torrent")
        && !trimmed.contains("://")
        && local.is_file()
        && let Ok(path) = std::path::absolute(local)
    {
        return file_url(&path);
    }
    if !trimmed.contains("://") && !trimmed.contains(char::is_whitespace) && trimmed.contains('.') {
        format!("https://{trimmed}")
    } else {
        url
    }
}
/// `file://` URL for a local torrent file, escaping characters URL parsing
/// would otherwise treat as query/fragment/escape delimiters.
fn file_url(path: &std::path::Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text
        .replace('%', "%25")
        .replace('#', "%23")
        .replace('?', "%3F");
    if text.starts_with('/') {
        format!("file://{text}")
    } else {
        format!("file:///{text}")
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
fn exit_code(fault: &Fault) -> i32 {
    if fault.code == "CANCELLED" {
        130
    } else if fault.blocked() {
        3
    } else {
        1
    }
}
/// Commands that print human text unless `--json` is given. Every other
/// command is part of the JSON interface and always prints the envelope.
enum Human {
    Download(String, Options),
    Resume(String),
    Tasks,
    Doctor,
}
/// Like `Cli::try_parse_from`, but top-level download options are refused when a
/// subcommand is used instead of being silently ignored (`dl -o x tasks`).
fn parse_from<I, T>(args: I) -> Result<Cli, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let mut command = Cli::command();
    let matches = command.try_get_matches_from_mut(args)?;
    let cli = Cli::from_arg_matches(&matches)?;
    if cli.command.is_some() {
        for id in [
            "output",
            "quality",
            "max_bytes",
            "allow_unknown",
            "connections",
            "variant",
        ] {
            if matches.value_source(id) == Some(ValueSource::CommandLine) {
                return Err(command.error(
                    ErrorKind::ArgumentConflict,
                    format!(
                        "--{} only applies to a download: dl get URL --{0} …",
                        id.replace('_', "-")
                    ),
                ));
            }
        }
    }
    Ok(cli)
}
fn human_command(cli: Cli) -> Result<Human, Box<Cli>> {
    if cli.json {
        return Err(Box::new(cli));
    }
    match cli.command {
        None => Ok(Human::Download(
            normalize_url(cli.url.expect("URL or command is present")),
            cli.options.into(),
        )),
        Some(Command::Get { url, options }) => {
            Ok(Human::Download(normalize_url(url), options.into()))
        }
        Some(Command::Resume { id }) => Ok(Human::Resume(id)),
        Some(Command::Tasks) => Ok(Human::Tasks),
        Some(Command::Doctor) => Ok(Human::Doctor),
        command => Err(Box::new(Cli { command, ..cli })),
    }
}
#[tokio::main]
async fn main() {
    let cli = parse_from(std::env::args_os()).unwrap_or_else(|error| error.exit());
    let cancel = CancellationToken::new();
    let signal = cancel.clone();
    tokio::spawn(async move {
        shutdown_signal().await;
        signal.cancel();
    });
    if cli.command.is_none() && cli.url.is_none() {
        let _ = Cli::command().print_help();
        std::process::exit(2);
    }
    let home = cli.data.clone().unwrap_or_else(default_home);
    if !cli.json
        && matches!(
            cli.command,
            Some(Command::Gopeed {
                command: GopeedControl::Install { .. }
            })
        )
    {
        match run(cli, home, cancel).await {
            Ok(result) => desktop::report(&result),
            Err(fault) => {
                eprintln!(
                    "安装失败 / Installation failed [{}] {}",
                    fault.code, fault.message
                );
                std::process::exit(exit_code(&fault));
            }
        }
        return;
    }
    let cli = match human_command(cli) {
        Err(cli) => cli,
        Ok(human) => {
            let result = match human {
                Human::Download(url, options) => human::download(&home, url, options, cancel).await,
                Human::Resume(id) => human::resume(&home, &id, cancel).await,
                Human::Tasks => human::tasks(&home),
                Human::Doctor => human::doctor(&home, &cancel).await,
            };
            if let Err(fault) = result {
                human::report(&fault);
                std::process::exit(exit_code(&fault));
            }
            return;
        }
    };
    let (body, code) = match run(*cli, home, cancel).await {
        Ok(data) => (
            json!({"schema_version":"1","status":if data.get("status")==Some(&json!("completed")){"completed"}else{"ok"},"data":data}),
            0,
        ),
        Err(fault) => (
            json!({"schema_version":"1","status":if fault.blocked(){"blocked"}else{"failed"},"error":fault}),
            exit_code(&fault),
        ),
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&body).expect("serializable API response")
    );
    std::process::exit(code);
}
async fn run(cli: Cli, home: PathBuf, cancel: CancellationToken) -> Result<Value, Fault> {
    let command = match cli.command {
        Some(command) => command,
        None => Command::Get {
            url: cli.url.expect("checked before JSON dispatch"),
            options: cli.options,
        },
    };
    match command {
        Command::Capabilities => return Ok(dl_core::capabilities()),
        Command::Api {
            command: Api::Describe,
        } => return Ok(describe()),
        Command::Doctor => {
            return Ok(installer::doctor(&home, &cancel).await);
        }
        Command::Gopeed { command } => return gopeed_setup::run(home, command).await,
        Command::Serve { port } => return serve::run(home, port, cancel).await,
        _ => {}
    }
    let engine = Engine::open(home)?;
    match command {
        Command::Get { url, options } => Ok(json!(
            engine
                .download(Source::url(normalize_url(url)), options.into(), cancel)
                .await?
        )),
        Command::Probe { url } => Ok(json!(
            engine
                .probe(Source::url(normalize_url(url)), cancel)
                .await?
        )),
        Command::Preview { id } => Ok(json!(engine.preview(&id, cancel).await?)),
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
        Command::Tui {
            url,
            password,
            output,
        } => {
            tui::run(&engine, url.map(normalize_url), password, output, cancel).await?;
            Ok(json!({"closed":true}))
        }
        Command::Worker { once, control } => match control {
            None => engine.run_worker(once, cancel).await,
            Some(_) if once => Err(input_error("--once applies to foreground worker execution")),
            Some(WorkerControl::Start) => {
                workers::start_worker(&engine).await?;
                Ok(json!({"running":true}))
            }
            Some(WorkerControl::Status) => Ok(json!({"running":engine.worker_running()?})),
            Some(WorkerControl::Stop) => engine.stop_worker(),
        },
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
        Command::Pan { command } => match command {
            Pan::Folder {
                share,
                include,
                exclude,
                dry_run,
                plan_only,
                allow_save,
                destination,
                options,
            } => {
                engine
                    .pan_folder(
                        dl_core::pan::FolderRequest {
                            share: share.into(),
                            include,
                            exclude,
                            dry_run,
                            plan_only,
                            allow_save,
                            destination,
                            options: options.into(),
                        },
                        cancel,
                    )
                    .await
            }
            Pan::List(share) => Ok(json!(engine.pan_list(share.into(), cancel).await?)),
            Pan::Download {
                share,
                file_id,
                allow_save,
                destination,
                options,
                enqueue,
            } => {
                let request = dl_core::pan::DownloadRequest {
                    share: share.into(),
                    file_id,
                    allow_save,
                    destination,
                    options: options.into(),
                };
                if enqueue {
                    engine.enqueue_pan(&request, cancel).await
                } else {
                    Ok(json!(engine.pan_download(request, cancel).await?))
                }
            }
        },
        Command::Login(args)
        | Command::Account {
            command: Account::Login(args),
        } => {
            let engine = engine.scoped_account(&args.site, args.account.as_deref())?;
            login::run(
                &engine,
                &args.site,
                args.browser,
                args.browser_path.as_deref(),
                args.qr_file.as_deref(),
                cancel,
            )
            .await
        }
        Command::Account { command } => match command {
            Account::Login(_) => unreachable!(),
            Account::List { site } => {
                if site != "quark" {
                    return Err(input_error("Named accounts are supported for quark"));
                }
                engine.quark_accounts()
            }
            Account::Use { site, name } => {
                engine.named_account(&site, &name)?.use_quark_account(&name)
            }
            Account::Check { site, account } => {
                let scoped = engine.scoped_account(&site, account.as_deref())?;
                scoped.check_account(&site, &cancel).await
            }
            Account::Status { site, account } => engine
                .scoped_account(&site, account.as_deref())?
                .site_session_status(&site),
            Account::Clear { site, account } => engine
                .scoped_account(&site, account.as_deref())?
                .clear_site_session(&site),
            Account::Import {
                site,
                account,
                input,
            } => {
                let engine = engine.scoped_account(&site, account.as_deref())?;
                let cookies = serde_json::from_value(read_input(&input)?).map_err(|_| {
                    input_error("Expected an array of scoped cookies; values are not echoed")
                })?;
                engine.import_site_session(&site, cookies)
            }
        },
        Command::Tasks => Ok(json!(engine.tasks()?)),
        Command::Gopeed { .. } | Command::Serve { .. } => {
            unreachable!("handled before opening the engine")
        }
        Command::Expand { id, entry } => Ok(json!(engine.expand(&id, &entry, cancel).await?)),
        Command::Api {
            command: Api::Call { operation, input },
        } => dl_core::api::call(&engine, &operation, read_input(&input)?, cancel).await,
        Command::Capabilities | Command::Api { .. } | Command::Doctor => unreachable!(),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sizes() {
        assert_eq!(parse_size("1048576"), Ok(1 << 20));
        assert_eq!(parse_size("500M"), Ok(500 << 20));
        assert_eq!(parse_size("4g"), Ok(4 << 30));
        assert_eq!(parse_size("2GiB"), Ok(2 << 30));
        assert_eq!(parse_size("10kb"), Ok(10 << 10));
        assert!(parse_size("G").is_err());
        assert!(parse_size("-1").is_err());
        assert!(parse_size("99999999999T").is_err());
        assert_eq!(parse_size("1G"), Ok(dl_core::model::DEFAULT_BUDGET));
    }
    #[test]
    fn urls() {
        assert_eq!(
            normalize_url("www.youtube.com/watch?v=x".into()),
            "https://www.youtube.com/watch?v=x"
        );
        assert_eq!(normalize_url("http://a.b/c".into()), "http://a.b/c");
        assert_eq!(
            normalize_url("magnet:?xt=urn:btih:x".into()),
            "magnet:?xt=urn:btih:x"
        );
        assert_eq!(
            file_url(std::path::Path::new("/tmp/a b#1?.torrent")),
            "file:///tmp/a b%231%3F.torrent"
        );
        let share = "看看这个 https://v.douyin.com/abc/ 复制此链接";
        assert_eq!(normalize_url(share.into()), share);
    }
    #[test]
    fn cli_shapes() {
        Cli::command().debug_assert();
        let cli = parse_from(["dl", "https://a.b/c", "-o", "x", "-q", "audio"]).unwrap();
        assert!(cli.command.is_none() && cli.url.is_some());
        let cli =
            parse_from(["dl", "--json", "get", "https://a.b/c", "--max-bytes", "2G"]).unwrap();
        assert!(
            cli.json
                && matches!(cli.command, Some(Command::Get { options, .. }) if options.max_bytes == 2 << 30)
        );
        for args in [["dl", "--json", "tasks"], ["dl", "tasks", "--json"]] {
            let cli = parse_from(args).unwrap();
            assert!(cli.json && cli.url.is_none() && matches!(cli.command, Some(Command::Tasks)));
        }
        let cli = parse_from(["dl", "--json", "https://a.b/c"]).unwrap();
        assert!(cli.json && cli.command.is_none() && cli.url.is_some());
        // Transfer options belong to the download, not to other commands.
        assert!(parse_from(["dl", "-o", "x", "tasks"]).is_err());
        let cli = parse_from(["dl", "resume", "id", "--data", "/tmp/x"]).unwrap();
        assert!(matches!(cli.command, Some(Command::Resume { .. })) && cli.data.is_some());
    }
}
