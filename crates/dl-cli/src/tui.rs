use crossterm::{
    cursor,
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute,
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use dl_core::{
    Engine,
    jobs::Job,
    model::{Fault, Options},
    pan::{DownloadRequest, Listing, ShareRequest},
};
use std::{
    collections::BTreeSet,
    io::{self, IsTerminal, Write},
    path::PathBuf,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

struct Screen;
impl Screen {
    fn enter() -> Result<Self, Fault> {
        terminal::enable_raw_mode().map_err(|e| Fault::io("tui", e))?;
        let screen = Self;
        execute!(io::stdout(), EnterAlternateScreen, cursor::Hide)
            .map_err(|e| Fault::io("tui", e))?;
        Ok(screen)
    }
}
impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), cursor::Show, LeaveAlternateScreen);
        let _ = terminal::disable_raw_mode();
    }
}
fn safe(s: &str, width: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(width).collect()
}
struct App {
    url: String,
    password: String,
    parent: String,
    parents: Vec<String>,
    listing: Option<Listing>,
    selected: BTreeSet<String>,
    index: usize,
    queue_tab: bool,
    jobs: Vec<Job>,
    message: String,
    input: Option<(bool, String)>,
    confirm: bool,
}
impl App {
    fn share(&self) -> ShareRequest {
        ShareRequest {
            url: self.url.clone(),
            password: self.password.clone(),
            parent: self.parent.clone(),
        }
    }
    fn draw(&self, running: bool) -> Result<(), Fault> {
        let (width, height) = terminal::size().map_err(|e| Fault::io("tui", e))?;
        let width = width.saturating_sub(1) as usize;
        let mut rows = vec![
            format!(
                "dl | {} | worker: {}",
                if self.queue_tab {
                    "QUEUE"
                } else {
                    "CLOUD SHARE"
                },
                if running { "running" } else { "stopped" }
            ),
            "Tab: switch | arrows: move | q: exit (downloads continue)".into(),
        ];
        if self.queue_tab {
            rows.push("p: cancel | r: retry | s: start worker".into());
            for (n, j) in self
                .jobs
                .iter()
                .enumerate()
                .skip(self.index.saturating_sub(height.saturating_sub(8) as usize))
            {
                rows.push(format!(
                    "{} {} {:?} {}",
                    if n == self.index { ">" } else { " " },
                    j.id,
                    j.status,
                    j.operation
                ));
            }
        } else {
            rows.push("o: URL | c: passcode | Enter: open dir | Backspace: parent | Space: select | d: download".into());
            rows.push(format!(
                "Parent: {} | selected: {}",
                self.parent,
                self.selected.len()
            ));
            if let Some(list) = &self.listing {
                for (n, e) in list
                    .entries
                    .iter()
                    .enumerate()
                    .skip(self.index.saturating_sub(height.saturating_sub(9) as usize))
                {
                    rows.push(format!(
                        "{} [{}] {} {} ({})",
                        if n == self.index { ">" } else { " " },
                        if self.selected.contains(&e.id) {
                            "x"
                        } else {
                            " "
                        },
                        if e.is_dir { "DIR" } else { "FILE" },
                        e.name,
                        e.size
                    ));
                }
            }
        }
        let mut out = io::stdout();
        execute!(out, cursor::MoveTo(0, 0), Clear(ClearType::All))
            .map_err(|e| Fault::io("tui", e))?;
        for row in rows.iter().take(height.saturating_sub(3) as usize) {
            write!(out, "{}\r\n", safe(row, width)).map_err(|e| Fault::io("tui", e))?;
        }
        let footer = if let Some((password, input)) = &self.input {
            format!(
                "{}: {} (Enter confirms, Esc cancels)",
                if *password { "Passcode" } else { "Share URL" },
                if *password {
                    "*".repeat(input.chars().count())
                } else {
                    input.clone()
                }
            )
        } else if self.confirm {
            if self
                .listing
                .as_ref()
                .is_some_and(|l| matches!(l.provider, "quark" | "123"))
            {
                "Queue selection and allow retained cloud copies in your drive root? y / n".into()
            } else {
                "Queue selected files for download? y / n".into()
            }
        } else {
            self.message.clone()
        };
        execute!(out, cursor::MoveTo(0, height.saturating_sub(2)))
            .map_err(|e| Fault::io("tui", e))?;
        write!(out, "{}", safe(&footer, width)).map_err(|e| Fault::io("tui", e))?;
        out.flush().map_err(|e| Fault::io("tui", e))
    }
    async fn load(&mut self, engine: &Engine, cancel: &CancellationToken) {
        self.message = "Loading share...".into();
        let _ = self.draw(engine.worker_running().unwrap_or(false));
        self.selected.clear();
        self.index = 0;
        self.listing = None;
        let operation = engine.pan_list(self.share(), cancel.child_token());
        let result = interruptible(operation, cancel).await;
        match result {
            Ok(list) => {
                self.listing = Some(list);
                self.message = "Space selects files; d confirms the download.".into();
            }
            Err(e) => self.message = e.to_string(),
        }
    }
}
async fn interruptible<T>(
    operation: impl std::future::Future<Output = Result<T, Fault>>,
    cancel: &CancellationToken,
) -> Result<T, Fault> {
    tokio::pin!(operation);
    loop {
        tokio::select! {
            result = &mut operation => break result,
            _ = cancel.cancelled() => break Err(Fault::cancelled()),
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                if event::poll(Duration::ZERO).unwrap_or(false)
                    && let Ok(Event::Key(key)) = event::read()
                    && (key.code == KeyCode::Esc || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))) {
                    break Err(Fault::cancelled());
                }
            }
        }
    }
}
pub async fn run(
    engine: &Engine,
    url: Option<String>,
    password: String,
    output: PathBuf,
    cancel: CancellationToken,
) -> Result<(), Fault> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(Fault::new(
            "TTY_REQUIRED",
            "tui",
            "TUI needs an interactive terminal",
        ));
    }
    let _screen = Screen::enter()?;
    let mut app = App {
        url: url.unwrap_or_default(),
        password,
        parent: "0".into(),
        parents: vec![],
        listing: None,
        selected: BTreeSet::new(),
        index: 0,
        queue_tab: false,
        jobs: vec![],
        message: "o: enter a share URL; Tab: view jobs.".into(),
        input: None,
        confirm: false,
    };
    if !app.url.is_empty() {
        app.load(engine, &cancel).await;
    }
    while !cancel.is_cancelled() {
        app.jobs = engine.jobs(100)?;
        app.draw(engine.worker_running()?)?;
        if !event::poll(Duration::from_millis(150)).map_err(|e| Fault::io("tui", e))? {
            continue;
        }
        let Event::Key(key) = event::read().map_err(|e| Fault::io("tui", e))? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            break;
        }
        if let Some((password, input)) = &mut app.input {
            match key.code {
                KeyCode::Esc => app.input = None,
                KeyCode::Enter => {
                    if *password {
                        app.password = input.clone();
                    } else {
                        app.url = super::normalize_url(input.clone());
                        app.password.clear();
                        app.parent = "0".into();
                        app.parents.clear();
                    }
                    app.input = None;
                    app.load(engine, &cancel).await;
                }
                KeyCode::Backspace => {
                    input.pop();
                }
                KeyCode::Char(c) if !c.is_control() && input.len() < 4096 => input.push(c),
                _ => {}
            }
            continue;
        }
        if app.confirm {
            app.confirm = false;
            if key.code == KeyCode::Char('y') {
                let mut count = 0;
                for id in app.selected.clone() {
                    let request = DownloadRequest {
                        share: app.share(),
                        file_id: id.clone(),
                        allow_save: true,
                        destination: "0".into(),
                        options: Options {
                            output: output.clone(),
                            ..Options::default()
                        },
                    };
                    match interruptible(engine.enqueue_pan(&request, cancel.clone()), &cancel).await
                    {
                        Ok(_) => {
                            count += 1;
                            app.selected.remove(&id);
                        }
                        Err(e) => {
                            app.message = e.to_string();
                            break;
                        }
                    }
                }
                let previous = app.message.clone();
                if count > 0 {
                    app.message = match super::workers::start_worker(engine).await {
                        Ok(()) if !app.selected.is_empty() => format!("Queued {count}. {previous}"),
                        Ok(()) => format!("Queued {count} file(s)."),
                        Err(e) => format!("Queued {count}; {e}"),
                    };
                }
            }
            continue;
        }
        let length = if app.queue_tab {
            app.jobs.len()
        } else {
            app.listing.as_ref().map(|l| l.entries.len()).unwrap_or(0)
        };
        app.index = app.index.min(length.saturating_sub(1));
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => break,
            KeyCode::Tab => {
                app.queue_tab = !app.queue_tab;
                app.index = 0;
            }
            KeyCode::Down => app.index = (app.index + 1).min(length.saturating_sub(1)),
            KeyCode::Up => app.index = app.index.saturating_sub(1),
            KeyCode::Char('s') if app.queue_tab => {
                app.message = match super::workers::start_worker(engine).await {
                    Ok(()) => "Worker running".into(),
                    Err(e) => e.to_string(),
                };
            }
            KeyCode::Char('p' | 'r') if app.queue_tab => {
                if let Some(job) = app.jobs.get(app.index) {
                    let result = if key.code == KeyCode::Char('p') {
                        engine.cancel_job(&job.id)
                    } else {
                        engine.retry_job(&job.id)
                    };
                    app.message = match result {
                        Ok(j) => format!("{} {:?}", j.id, j.status),
                        Err(e) => e.to_string(),
                    };
                    if key.code == KeyCode::Char('r')
                        && let Err(e) = super::workers::start_worker(engine).await
                    {
                        app.message = e.to_string();
                    }
                }
            }
            KeyCode::Char('o') if !app.queue_tab => app.input = Some((false, String::new())),
            KeyCode::Char('c') if !app.queue_tab => app.input = Some((true, String::new())),
            KeyCode::Char(' ') if !app.queue_tab => {
                if let Some(entry) = app.listing.as_ref().and_then(|l| l.entries.get(app.index))
                    && !entry.is_dir
                    && !app.selected.remove(&entry.id)
                {
                    app.selected.insert(entry.id.clone());
                }
            }
            KeyCode::Char('d') if !app.queue_tab && !app.selected.is_empty() => app.confirm = true,
            KeyCode::Enter if !app.queue_tab => {
                if let Some(entry) = app.listing.as_ref().and_then(|l| l.entries.get(app.index))
                    && entry.is_dir
                {
                    app.parents.push(app.parent.clone());
                    app.parent = entry.id.clone();
                    app.load(engine, &cancel).await;
                }
            }
            KeyCode::Backspace if !app.queue_tab => {
                if let Some(parent) = app.parents.pop() {
                    app.parent = parent;
                    app.load(engine, &cancel).await;
                }
            }
            _ => {}
        }
        tokio::task::yield_now().await;
    }
    Ok(())
}
