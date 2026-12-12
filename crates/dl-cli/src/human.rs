//! Human-readable front end for the everyday commands. It only composes the
//! public core steps (probe → plan → execute, resume, progress snapshots) and
//! adds no download policy of its own; `--json` bypasses it entirely.
use dl_core::{
    Engine,
    model::{Fault, Options, Source, Status, Task},
    progress::Progress,
};
use std::{
    future::Future,
    io::{IsTerminal, Write},
    path::Path,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const COLLECTION: &str = "application/x-dl-collection";

pub async fn download(
    home: &Path,
    url: String,
    options: Options,
    cancel: CancellationToken,
) -> Result<(), Fault> {
    let engine = Engine::open(home)?;
    status(&format!("Resolving {}…", host(&url)));
    let probe = engine.probe(Source::url(url), cancel.clone()).await?;
    if probe.content_type == COLLECTION {
        eprintln!(
            "This collection has {} item(s). Choose files with --files 0,2,… or browse cloud folders with dl tui --url URL:",
            probe.entries.len()
        );
        for (n, entry) in probe.entries.iter().take(50).enumerate() {
            eprintln!("  {n:>4}  {}", entry.title);
        }
        if probe.entries.len() > 50 {
            eprintln!("  … {} more", probe.entries.len() - 50);
        }
        let mut options = options;
        let Some(files) = options.files.take() else {
            return Err(Fault::new(
                "SELECTION_REQUIRED",
                "plan",
                "Choose the items to download; nothing is selected implicitly",
            ));
        };
        return download_items(&engine, &probe, &files, options, cancel).await;
    }
    if probe.content_type == "application/x-bittorrent" && probe.entries.len() > 1 {
        eprintln!("Torrent files (choose with --files 0,2,…; default all):");
        for entry in probe.entries.iter().take(50) {
            let (title, size) = torrent_entry(&entry.title);
            eprintln!("  {:>4}  {:>10}  {title}", entry.id, size);
        }
        if probe.entries.len() > 50 {
            eprintln!(
                "  … {} more (add --json probe for all)",
                probe.entries.len() - 50
            );
        }
    }
    let quality = options.quality;
    let plan = engine.plan(&probe.id, options)?;
    let size = plan
        .expected_bytes
        .map_or_else(|| "size unknown".to_string(), bytes);
    let quality = if probe.variants.is_empty() {
        String::new()
    } else {
        format!(
            " · {}",
            serde_json::to_value(quality)
                .unwrap_or_default()
                .as_str()
                .unwrap_or("balanced")
        )
    };
    status(&format!("{} · {size}{quality}", plan.name));
    let plan_id = plan.id.clone();
    let task = with_progress(&engine, engine.execute(&plan_id, cancel), || {
        engine
            .saved_plan(&plan_id)
            .ok()
            .and_then(|plan| plan.task_id)
    })
    .await?;
    finished(&task);
    Ok(())
}

/// Explicitly selected collection items share one batch budget.
async fn download_items(
    engine: &Engine,
    probe: &dl_core::model::Probe,
    files: &[usize],
    options: Options,
    cancel: CancellationToken,
) -> Result<(), Fault> {
    let mut ids = Vec::new();
    for n in files {
        let entry = probe.entries.get(*n).ok_or_else(|| {
            Fault::new(
                "NOT_FOUND",
                "plan",
                &format!("There is no item {n}; numbers start at 0"),
            )
        })?;
        status(&format!("Resolving item {n}: {}", entry.title));
        let item = engine.expand(&probe.id, &entry.id, cancel.clone()).await?;
        if !ids.contains(&item.id) {
            ids.push(item.id);
        }
    }
    let batch = engine.plan_batch(&ids, options)?;
    let size = if batch.unknown_items > 0 {
        format!(
            "{} + {} of unknown size",
            bytes(batch.known_bytes),
            batch.unknown_items
        )
    } else {
        bytes(batch.known_bytes)
    };
    status(&format!("{} item(s) · {size}", batch.plans.len()));
    let batch_id = batch.id.clone();
    let result = with_progress(
        engine,
        async { engine.execute_batch(&batch_id, cancel).await },
        || {
            // Show the first selected item that is not complete yet.
            let batch = engine.batch(&batch_id).ok()?;
            batch.plans.iter().find_map(|plan| {
                let id = plan.task_id.clone()?;
                let task = engine.task(&id).ok()?;
                (!matches!(task.status, Status::Completed)).then_some(id)
            })
        },
    )
    .await?;
    for task in &result.tasks {
        finished(task);
    }
    Ok(())
}

pub async fn resume(home: &Path, id: &str, cancel: CancellationToken) -> Result<(), Fault> {
    let engine = Engine::open(home)?;
    let task = engine.task(id)?;
    if !matches!(task.status, Status::Completed) {
        status(&format!("Resuming {}", display_name(&task)));
    }
    let task = with_progress(&engine, engine.resume(id, cancel), || Some(id.to_string())).await?;
    finished(&task);
    Ok(())
}

pub fn tasks(home: &Path) -> Result<(), Fault> {
    let engine = Engine::open(home)?;
    let tasks = engine.tasks()?;
    // Media tracks are internal children of the merged download; list parents only.
    let children: std::collections::HashSet<String> = tasks
        .iter()
        .flat_map(|t| t.children.iter().cloned())
        .collect();
    let tasks: Vec<Task> = tasks
        .into_iter()
        .filter(|t| !children.contains(&t.id))
        .collect();
    if tasks.is_empty() {
        println!("No downloads yet.");
        return Ok(());
    }
    for task in tasks {
        let progress = engine.progress(&task.id).ok();
        let amount = match (&task.status, progress) {
            (Status::Completed, _) => task
                .artifacts
                .first()
                .map_or_else(String::new, |a| bytes(a.size)),
            (_, Some(p)) => match p.total_bytes {
                Some(total) if total > 0 => {
                    format!("{} / {}", bytes(p.durable_bytes), bytes(total))
                }
                _ => bytes(p.durable_bytes),
            },
            _ => String::new(),
        };
        println!(
            "{:<10} {:>21}  {}  {}",
            status_word(&task.status),
            amount,
            task.id,
            display_name(&task)
        );
    }
    eprintln!("Continue an unfinished download with: dl resume <id>");
    Ok(())
}

pub async fn doctor(home: &std::path::Path, cancel: &CancellationToken) -> Result<(), Fault> {
    let report = crate::installer::doctor(home, cancel).await;
    let mut missing = false;
    for (name, purpose) in [
        (
            "yt-dlp",
            "needed for YouTube, Bilibili and other video sites",
        ),
        ("ffmpeg", "needed to merge separate video and audio tracks"),
    ] {
        let tool = &report["tools"][name];
        if tool["available"] == true {
            let version = tool["version"].as_str().unwrap_or("");
            let version = version
                .strip_prefix("ffmpeg version ")
                .and_then(|v| v.split_whitespace().next())
                .unwrap_or(version);
            println!("ok       {name} {version}");
        } else {
            missing = true;
            println!("missing  {name} ({purpose})");
        }
    }
    println!(
        "{:8} Gopeed Desktop",
        if report["gopeed_detected"] == true {
            "detected"
        } else {
            "unknown"
        }
    );
    println!("ok       direct HTTP(S) and HLS downloads (built in)");
    if missing {
        println!();
        println!("Install the missing tools, e.g. `brew install yt-dlp ffmpeg` (macOS)");
        println!("or `pipx install yt-dlp`, or point DL_YTDLP / DL_FFMPEG at the executables.");
        println!(
            "Or run `dl gopeed dependencies --media-only` to install missing tools in this profile."
        );
    }
    Ok(())
}

pub fn report(fault: &Fault) {
    eprintln!("error: {}", fault.message);
    for cause in fault.cause_chain.iter().take(3) {
        eprintln!("  caused by: {cause}");
    }
    let resume = fault
        .task_id
        .as_ref()
        .map(|id| format!("Partial data is kept. Continue with: dl resume {id}"));
    let hint = match fault.code.as_str() {
        "NEEDS_EXTRACTOR" | "DEPENDENCY_MISSING" | "PROCESS_START_FAILED" => Some(
            "This link needs yt-dlp (and ffmpeg for video+audio). Install them, e.g.\n  \
             brew install yt-dlp ffmpeg\nor set DL_YTDLP=/path/to/yt-dlp. Check with: dl doctor"
                .to_string(),
        ),
        "SIZE_UNKNOWN" => Some(
            "The size is not known in advance. Re-run with --allow-unknown \
             (the --max-bytes cap still applies)."
                .into(),
        ),
        "BUDGET_EXCEEDED" => Some(
            "It is larger than the size cap (default 1G). Re-run with e.g. --max-bytes 4G, \
             or pick -q small."
                .into(),
        ),
        "OUTPUT_EXISTS" => {
            Some("A file with this name already exists. Choose another folder with -o.".into())
        }
        "NO_SUITABLE_VARIANT" => {
            Some("Try another quality: -q balanced | small | original | audio.".into())
        }
        "SELECTION_REQUIRED" => {
            Some("Choose items by number, e.g. --files 0,2 (numbers are listed above).".into())
        }
        "AUTH_REQUIRED" | "SITE_CHALLENGE" => {
            Some("The site wants a login. See `dl account status <site>` and docs/sites.md.".into())
        }
        "CANCELLED" => resume.clone().or(Some("Cancelled.".into())),
        _ => resume.clone(),
    };
    if let Some(hint) = hint {
        eprintln!("{hint}");
    }
    eprintln!(
        "(code {}; add --json for the full structured error)",
        fault.code
    );
}

/// Run a transfer while redrawing one progress line on an interactive stderr.
async fn with_progress<T>(
    engine: &Engine,
    transfer: impl Future<Output = Result<T, Fault>>,
    task_id: impl Fn() -> Option<String>,
) -> Result<T, Fault> {
    let mut meter = Meter::new(std::io::stderr().is_terminal());
    let mut transfer = std::pin::pin!(transfer);
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    loop {
        tokio::select! {
            result = &mut transfer => {
                meter.clear();
                return result;
            }
            _ = tick.tick(), if meter.enabled => {
                if let Some(progress) = task_id().and_then(|id| engine.progress(&id).ok()) {
                    meter.draw(&progress);
                }
            }
        }
    }
}

struct Meter {
    enabled: bool,
    drawn: bool,
    started: Instant,
    first_bytes: Option<u64>,
    last: Option<(Instant, u64)>,
    speed: f64,
}
impl Meter {
    fn new(enabled: bool) -> Self {
        Self {
            enabled,
            drawn: false,
            started: Instant::now(),
            first_bytes: None,
            last: None,
            speed: 0.0,
        }
    }
    fn draw(&mut self, progress: &Progress) {
        let now = Instant::now();
        let done = progress.durable_bytes;
        let base = *self.first_bytes.get_or_insert(done);
        if let Some((at, bytes)) = self.last {
            let elapsed = now.duration_since(at).as_secs_f64();
            if elapsed > 0.0 && done >= bytes {
                let current = (done - bytes) as f64 / elapsed;
                self.speed = if self.speed == 0.0 {
                    current
                } else {
                    0.7 * self.speed + 0.3 * current
                };
            }
        }
        self.last = Some((now, done));
        let complete = progress.total_bytes.is_some_and(|t| t > 0 && done >= t);
        let line = if matches!(progress.status, Status::Finalizing) || complete {
            "  finishing (merging/verifying)…".to_string()
        } else {
            let rate = if done > base && self.started.elapsed() > Duration::from_millis(500) {
                format!("  {}/s", bytes(self.speed as u64))
            } else {
                String::new()
            };
            match progress.total_bytes {
                Some(total) if total > 0 => {
                    let ratio = (done as f64 / total as f64).clamp(0.0, 1.0);
                    let filled = (ratio * 24.0).round() as usize;
                    let eta = if self.speed > 1.0 && done < total {
                        format!(
                            "  ETA {}",
                            clock(((total - done) as f64 / self.speed) as u64)
                        )
                    } else {
                        String::new()
                    };
                    format!(
                        "  [{}{}] {:>5.1}%  {} / {}{rate}{eta}",
                        "#".repeat(filled),
                        "-".repeat(24 - filled),
                        ratio * 100.0,
                        bytes(done),
                        bytes(total)
                    )
                }
                _ => format!("  {}{rate}", bytes(done)),
            }
        };
        eprint!("\r\x1b[2K{line}");
        let _ = std::io::stderr().flush();
        self.drawn = true;
    }
    fn clear(&mut self) {
        if self.drawn {
            eprint!("\r\x1b[2K");
            let _ = std::io::stderr().flush();
            self.drawn = false;
        }
    }
}

/// Torrent entry titles are `path (N bytes)`.
fn torrent_entry(title: &str) -> (&str, String) {
    title
        .strip_suffix(" bytes)")
        .and_then(|t| t.rsplit_once(" ("))
        .and_then(|(path, n)| n.parse().ok().map(|n| (path, bytes(n))))
        .unwrap_or((title, String::new()))
}

fn finished(task: &Task) {
    if task.artifacts.len() != 1 {
        println!("Saved: {}", task.path.display());
    }
    if task.artifacts.len() > 20 {
        println!("({} files)", task.artifacts.len());
        return;
    }
    for artifact in &task.artifacts {
        println!(
            "Saved: {} ({})",
            artifact.path.display(),
            bytes(artifact.size)
        );
    }
}

fn status(message: &str) {
    eprintln!("{message}");
}

fn display_name(task: &Task) -> String {
    task.path.file_name().map_or_else(
        || task.path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn status_word(status: &Status) -> &'static str {
    match status {
        Status::Queued => "queued",
        Status::Downloading => "partial",
        Status::Paused => "paused",
        Status::Failed => "failed",
        Status::Finalizing => "finishing",
        Status::Completed => "done",
    }
}

/// Name only the host: paths and query strings of signed URLs carry credentials.
fn host(url: &str) -> &str {
    if url.contains(char::is_whitespace) {
        return "shared link";
    }
    if url.starts_with("magnet:") {
        return "magnet link";
    }
    if url.starts_with("file:") {
        return "local file";
    }
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    authority.rsplit('@').next().unwrap_or(authority)
}

fn bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn clock(seconds: u64) -> String {
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formatting() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1536), "1.5 KiB");
        assert_eq!(bytes(1 << 30), "1.0 GiB");
        assert_eq!(clock(59), "0:59");
        assert_eq!(
            torrent_entry("a/b.iso (2048 bytes)"),
            ("a/b.iso", "2.0 KiB".to_string())
        );
        assert_eq!(torrent_entry("odd"), ("odd", String::new()));
        assert_eq!(clock(3725), "1:02:05");
        assert_eq!(host("https://x.y/v?sig=secret"), "x.y");
        assert_eq!(host("https://user:pw@x.y:8080/v"), "x.y:8080");
        assert_eq!(host("看 https://v.douyin.com/a/"), "shared link");
        assert_eq!(
            host("magnet:?xt=urn:btih:x&tr=https://t/passkey"),
            "magnet link"
        );
    }
}
