//! A persistent terminal frontend, not a second downloader or autonomous agent.
mod control;
mod render;
mod selection;
use control::{Action, Control, Phase, Transfer};
use crossterm::{
    event::{
        DisableBracketedPaste, EnableBracketedPaste, Event, EventStream, KeyCode, KeyEventKind,
        KeyModifiers,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use dl_core::{
    Engine,
    batch::BatchPlan,
    jobs::{Job, JobStatus},
    model::{Fault, Options, Probe, Quality, Source, Task},
    preview::Preview,
};
use futures_util::StreamExt;
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, List, ListItem, ListState, Paragraph, Wrap},
};
use selection::{default_cursor, selected_plan};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, VecDeque},
    io::{self, IsTerminal},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::mpsc, task::JoinHandle};
use tokio_util::sync::CancellationToken;

const SITES: [&str; 3] = ["douyin", "xiaohongshu", "wechat"];
const INPUT_LIMIT: usize = 8192;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Source,
    Jobs,
    History,
    Accounts,
    Settings,
    Help,
}
#[derive(Clone)]
struct View {
    probe: Probe,
    cursor: usize,
    selected: BTreeSet<usize>,
}
#[derive(Clone)]
enum Edit {
    Link,
    Output,
    Budget,
    Connections,
    Import(String),
}
#[derive(Clone)]
enum Approval {
    Batch,
    Retry(String),
    Resume(String),
    Clear(String),
}
struct State {
    control: Control,
    page: Page,
    view: Option<View>,
    back: Vec<View>,
    image: Option<Preview>,
    plan: Option<BatchPlan>,
    approval: Option<Approval>,
    options: Options,
    status: String,
    progress: String,
    editing: Option<(Edit, String)>,
    plain: bool,
    journal: VecDeque<String>,
    jobs: Vec<Job>,
    selected_job: Option<Job>,
    tasks: Vec<Task>,
    accounts: Vec<Value>,
    cursor: usize,
    queue: VecDeque<String>,
    active_job: Option<String>,
    last: Option<Value>,
    last_error: Option<Fault>,
}
impl State {
    fn say(&mut self, text: impl Into<String>) {
        self.status = text.into();
        self.journal.push_back(clean(&self.status));
        while self.journal.len() > 50 {
            self.journal.pop_front();
        }
    }
    fn error(&mut self, error: Fault) {
        self.say(format!(
            "{}: {} · /help for recovery",
            error.code, error.message
        ));
        self.last_error = Some(error);
    }
    fn invalidate(&mut self) {
        if self.control.apply(Action::Edit).invalidate {
            self.plan = None;
            self.approval = None;
        }
    }
    fn navigate(&mut self, page: Page) {
        if page != self.page {
            self.invalidate();
        }
        self.page = page;
        self.cursor = 0;
    }
    fn refresh(&mut self, engine: &Engine) -> Result<(), Fault> {
        let job_id = self.jobs.get(self.cursor).map(|j| j.id.clone());
        let task_id = self.tasks.get(self.cursor).map(|t| t.id.clone());
        self.jobs = engine.jobs(100)?;
        self.tasks = engine.tasks()?;
        // New tasks may appear while this page is open. Keep selection bound
        // to the displayed identity, not a shifting numeric row.
        if self.page == Page::Jobs {
            self.cursor = job_id
                .and_then(|id| self.jobs.iter().position(|j| j.id == id))
                .unwrap_or(0);
        } else if self.page == Page::History {
            self.cursor = task_id
                .and_then(|id| self.tasks.iter().position(|t| t.id == id))
                .unwrap_or(0);
        }
        self.selected_job = if self.page == Page::Jobs {
            self.jobs
                .get(self.cursor)
                .map(|job| engine.job(&job.id))
                .transpose()?
        } else {
            None
        };
        self.accounts = SITES
            .iter()
            .map(|site| engine.site_session_status(site))
            .collect::<Result<_, _>>()?;
        Ok(())
    }
    fn update_progress(&mut self, engine: &Engine) {
        let Some(job) = self
            .active_job
            .as_deref()
            .and_then(|id| engine.job(id).ok())
        else {
            self.progress.clear();
            return;
        };
        let ids: Vec<String> = if let Some(id) = job.task_id {
            vec![id]
        } else if let Some(id) = job.batch_id {
            engine
                .batch(&id)
                .map(|b| b.plans.into_iter().filter_map(|p| p.task_id).collect())
                .unwrap_or_default()
        } else {
            vec![]
        };
        self.progress = ids
            .iter()
            .take(2)
            .filter_map(|id| engine.progress(id).ok())
            .map(|p| {
                format!(
                    "{}: {} durable bytes",
                    p.id.chars().take(8).collect::<String>(),
                    p.durable_bytes
                )
            })
            .collect::<Vec<_>>()
            .join(" · ");
    }
    fn approve_recovery(&mut self, approval: Approval) {
        if self.control.apply(Action::Recover).recover {
            self.plan = None;
            self.approval = Some(approval);
            self.page = Page::Source;
            self.say("Confirm action – Enter confirms; Esc discards. Existing task bindings and budgets are retained.");
        } else {
            self.say("Wait for metadata work to finish or cancel it with Esc.");
        }
    }
}
struct Session;
impl Drop for Session {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            DisableBracketedPaste,
            LeaveAlternateScreen,
            crossterm::cursor::Show
        );
    }
}
enum Message {
    Probe(Result<Probe, Fault>, bool),
    Image(String, Result<Preview, Fault>),
    Plan(Result<BatchPlan, Fault>),
    Download(Result<Job, Fault>),
    Notice(Result<String, Fault>),
}
struct Runtime {
    engine: Arc<Engine>,
    cancel: CancellationToken,
    tx: mpsc::Sender<Message>,
    metadata_cancel: CancellationToken,
    transfer_cancel: CancellationToken,
    preview_cancel: CancellationToken,
    metadata: Option<JoinHandle<()>>,
    transfer: Option<JoinHandle<()>>,
    preview: Option<JoinHandle<()>>,
}
fn spawn(
    tx: mpsc::Sender<Message>,
    future: impl std::future::Future<Output = Message> + Send + 'static,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let _ = tx.send(future.await).await;
    })
}
fn clean(text: impl ToString) -> String {
    text.to_string()
        .chars()
        .filter(|c| !c.is_control())
        .take(1000)
        .collect()
}
fn append_input(text: &mut String, value: &str) {
    for c in value.chars().filter(|c| !c.is_control()) {
        if text.len() + c.len_utf8() > INPUT_LIMIT {
            break;
        }
        text.push(c);
    }
}
impl Runtime {
    fn probe(
        &mut self,
        state: &mut State,
        url: Option<String>,
        saved: Option<String>,
        entry: Option<(String, String)>,
    ) {
        if !state.control.apply(Action::Resolve).resolve {
            state.say("Metadata operation is still running; Esc cancels it.");
            return;
        }
        state.plan = None;
        state.approval = None;
        state.page = Page::Source;
        if entry.is_none() {
            state.view = None;
            state.back.clear();
            state.image = None;
        }
        self.preview_cancel.cancel();
        self.metadata_cancel = self.cancel.child_token();
        let token = self.metadata_cancel.clone();
        let e = self.engine.clone();
        state.say("Probing… Input links are not kept in the activity log.");
        self.metadata = Some(spawn(self.tx.clone(), async move {
            let push = entry.is_some();
            let result = if let Some((id, entry)) = entry {
                e.expand(&id, &entry, token).await
            } else if let Some(id) = saved {
                e.saved_probe(&id)
            } else {
                e.probe(Source::url(url.unwrap_or_default()), token).await
            };
            Message::Probe(result, push)
        }));
    }
    fn plan(&mut self, state: &mut State) {
        let Some(view) = state.view.clone() else {
            return;
        };
        if !state.control.apply(Action::Plan).plan {
            return;
        }
        self.metadata_cancel = self.cancel.child_token();
        let token = self.metadata_cancel.clone();
        let e = self.engine.clone();
        let options = state.options.clone();
        state.say("Resolving explicit selection and checking budget…");
        self.metadata = Some(spawn(self.tx.clone(), async move {
            Message::Plan(selected_plan(e, view, options, token).await)
        }));
    }
    fn confirm(&mut self, state: &mut State) {
        if !state.control.apply(Action::Approve).enqueue {
            state.say("Confirmation unavailable (queue limit: 64); no work was submitted.");
            return;
        }
        let result =
            (|| -> Result<Option<Job>, Fault> {
                match state.approval.clone().ok_or_else(|| {
                    Fault::new("STATE_ERROR", "tui", "Missing confirmation binding")
                })? {
                    Approval::Batch => {
                        let plan = state.plan.as_ref().ok_or_else(|| {
                            Fault::new("STATE_ERROR", "tui", "Missing frozen plan")
                        })?;
                        self.engine
                            .submit_job(
                                "batch.execute",
                                json!({"id":plan.id}),
                                Some(&format!("tui:batch:{}", plan.id)),
                            )
                            .map(Some)
                    }
                    Approval::Retry(id) => {
                        let job = self.engine.job(&id)?;
                        if job.status == JobStatus::Running {
                            self.engine.recover_jobs()?;
                        }
                        if job.status == JobStatus::Queued {
                            Ok(Some(job))
                        } else {
                            self.engine.retry_job(&id).map(Some)
                        }
                    }
                    Approval::Resume(id) => {
                        let job = self.engine.submit_job(
                            "resume",
                            json!({"id":id}),
                            Some(&format!("tui:resume:{id}")),
                        )?;
                        if matches!(job.status, JobStatus::Queued | JobStatus::Completed) {
                            Ok(Some(job))
                        } else {
                            if job.status == JobStatus::Running {
                                self.engine.recover_jobs()?;
                            }
                            self.engine.retry_job(&job.id).map(Some)
                        }
                    }
                    Approval::Clear(site) => {
                        self.engine.clear_site_session(&site)?;
                        Ok(None)
                    }
                }
            })();
        match result {
            Ok(Some(job))
                if job.status == JobStatus::Queued
                    && !state.queue.contains(&job.id)
                    && state.active_job.as_deref() != Some(&job.id) =>
            {
                state.queue.push_back(job.id.clone());
                state.control.apply(Action::Submitted);
                state.say(format!(
                    "Queued job {}. /jobs opens queue; n adds another link.",
                    job.id
                ));
                state.approval = None;
                state.plan = None;
                state.last_error = None;
            }
            Ok(job) => {
                state.control.apply(Action::SubmissionUnused);
                state.approval = None;
                state.plan = None;
                state.last_error = None;
                state.say(if job.is_some() {
                    "Already queued, running or completed; no duplicate work."
                } else {
                    "Session cleared locally (not remote logout or secure erasure)."
                });
            }
            Err(error) => {
                state.control.apply(Action::SubmitFailed);
                state.error(error);
            }
        }
    }
    fn pump(&mut self, state: &mut State) {
        if state.queue.is_empty() || !state.control.apply(Action::StartTransfer).start {
            return;
        }
        let id = state.queue.pop_front().expect("queue/control invariant");
        state.active_job = Some(id.clone());
        self.transfer_cancel = self.cancel.child_token();
        let e = self.engine.clone();
        let token = self.transfer_cancel.clone();
        self.transfer = Some(spawn(self.tx.clone(), async move {
            Message::Download(e.run_job(&id, token).await)
        }));
    }
    fn quit(&self, state: &mut State) {
        state.control.apply(Action::Quit);
        self.metadata_cancel.cancel();
        self.transfer_cancel.cancel();
        self.preview_cancel.cancel();
        state.say("Closing: checkpointing active work. Queued jobs remain saved; no hidden worker continues.");
    }
    fn cancel(&self, state: &mut State) {
        if state.control.metadata_busy() {
            self.metadata_cancel.cancel();
        } else if state.control.apply(Action::CancelTransfer).cancel_transfer {
            self.transfer_cancel.cancel();
        }
        state.say("Cancelling; waiting for durable checkpoints…");
    }
    fn cancel_job(&self, state: &mut State, id: &str) -> Result<(), Fault> {
        self.engine.cancel_job(id)?;
        if let Some(index) = state.queue.iter().position(|entry| entry == id) {
            state.queue.remove(index);
            state.control.apply(Action::DropPending);
        }
        if state.active_job.as_deref() == Some(id)
            && state.control.apply(Action::CancelTransfer).cancel_transfer
        {
            self.transfer_cancel.cancel();
        }
        state.say("Cancellation requested. Retained data is not deleted.");
        Ok(())
    }
    async fn message(&mut self, state: &mut State, message: Message) {
        match message {
            Message::Probe(result, push) => {
                match result {
                    Ok(probe) => {
                        state.control.apply(Action::Resolved);
                        if push && let Some(view) = state.view.take() {
                            state.back.push(view);
                        }
                        let cursor = default_cursor(&probe, &state.options);
                        let id = probe.id.clone();
                        let preview = probe.preview;
                        state.view = Some(View {
                            probe,
                            cursor,
                            selected: BTreeSet::new(),
                        });
                        state.image = None;
                        state.last_error = None;
                        state.say("Choose a format or expand an entry; Enter creates a plan, never starts immediately.");
                        self.preview_cancel.cancel();
                        if let Some(job) = self.preview.take() {
                            let _ = job.await;
                        }
                        if preview && !state.control.closing() {
                            self.preview_cancel = self.cancel.child_token();
                            let e = self.engine.clone();
                            let token = self.preview_cancel.clone();
                            self.preview = Some(spawn(self.tx.clone(), async move {
                                Message::Image(id.clone(), e.preview(&id, token).await)
                            }));
                        }
                    }
                    Err(error) => {
                        state.control.apply(Action::ResolveFailed);
                        state.view = None;
                        state.error(error);
                    }
                }
                if let Some(job) = self.metadata.take() {
                    let _ = job.await;
                }
            }
            Message::Image(id, result) => {
                if state.view.as_ref().is_some_and(|v| v.probe.id == id)
                    && let Ok(image) = result
                {
                    state.image = Some(image);
                }
            }
            Message::Plan(result) => {
                match result {
                    Ok(plan) => {
                        state.control.apply(Action::Planned);
                        if state.control.phase() == Phase::Ready {
                            state.plan = Some(plan);
                            state.approval = Some(Approval::Batch);
                            state.page = Page::Source;
                            state.last_error = None;
                            state.say("Confirm plan – Enter queues this exact frozen selection; Esc discards.");
                        } else {
                            state.plan = None;
                            state.approval = None;
                            state.say("Plan result discarded after navigation; return to Download and plan explicitly.");
                        }
                    }
                    Err(error) => {
                        state.control.apply(Action::PlanFailed);
                        state.error(error);
                    }
                }
                if let Some(job) = self.metadata.take() {
                    let _ = job.await;
                }
            }
            Message::Download(result) => {
                state.control.apply(Action::TransferDone);
                state.active_job = None;
                state.progress.clear();
                match result {
                    Ok(job) => {
                        if job.status == JobStatus::Completed {
                            state.last = job.result.as_ref().and_then(|r| r.get("data")).cloned();
                            state.last_error = None;
                            state.say(format!(
                                "Completed job {}. n adds another link; /history shows files.",
                                job.id
                            ));
                        } else {
                            let error = job.result.as_ref().and_then(|r| r.get("error"));
                            let code = error
                                .and_then(|e| e.get("code"))
                                .and_then(Value::as_str)
                                .unwrap_or("JOB_STOPPED");
                            let message = error
                                .and_then(|e| e.get("message"))
                                .and_then(Value::as_str)
                                .unwrap_or("Job stopped; retry explicitly from /jobs");
                            state.error(Fault::new(code, "tui", message));
                        }
                    }
                    Err(error) => state.error(error),
                }
                if let Some(job) = self.transfer.take() {
                    let _ = job.await;
                }
            }
            Message::Notice(result) => {
                state.control.apply(Action::ResolveFailed);
                match result {
                    Ok(text) => state.say(text),
                    Err(error) => state.error(error),
                }
                if let Some(job) = self.metadata.take() {
                    let _ = job.await;
                }
            }
        }
    }
    fn command(&mut self, state: &mut State, line: String) -> Result<(), Fault> {
        let line = line.trim();
        if line.is_empty() {
            return Ok(());
        }
        if !line.starts_with('/') {
            self.probe(state, Some(line.into()), None, None);
            return Ok(());
        }
        let (command, arg) = line.split_once(' ').unwrap_or((line, ""));
        let arg = arg.trim();
        match command {
            "/new" => { state.navigate(Page::Source); state.editing=Some((Edit::Link,String::new())); }
            "/tasks"|"/jobs" => state.navigate(Page::Jobs),
            "/history" => state.navigate(Page::History),
            "/accounts" => state.navigate(Page::Accounts),
            "/settings" => state.navigate(Page::Settings),
            "/save-settings" => {
                self.engine.save_ui_options(state.options.clone())?;
                state.say("TUI defaults saved in private state; plain dl loads them. Existing jobs are unchanged.");
            }
            "/load-settings" => {
                if state.control.metadata_busy() { state.say("Finish metadata work before loading settings."); }
                else if let Some(options)=self.engine.ui_options()? {
                    options.validate()?; state.invalidate(); state.options=options;
                    state.say("Saved TUI settings loaded; confirmation invalidated.");
                } else { state.say("No saved TUI settings yet."); }
            }
            "/help" => state.navigate(Page::Help),
            "/quit" => self.quit(state),
            "/retry" if !arg.is_empty() => { self.engine.job(arg)?; state.approve_recovery(Approval::Retry(arg.into())); }
            "/resume" if !arg.is_empty() => { self.engine.task(arg)?; state.approve_recovery(Approval::Resume(arg.into())); }
            "/cancel" if !arg.is_empty() => self.cancel_job(state,arg)?,
            "/cancel" => self.cancel(state),
            "/login" => {
                let value=self.engine.site_session_status(arg)?;
                state.say(format!("Open {} in your browser, then /import {}. No browser is opened automatically; authentication is not checked.",value["login_url"].as_str().unwrap_or(""),arg));
            }
            "/import" => { self.engine.site_session_status(arg)?; state.editing=Some((Edit::Import(arg.into()),String::new())); state.say("Enter a private cookie JSON file path, never cookie values. Import replaces this site's snapshot only."); }
            "/clear" => { self.engine.site_session_status(arg)?; state.approve_recovery(Approval::Clear(arg.into())); }
            "/refresh" if !arg.is_empty() => {
                if state.control.transfer()!=Transfer::Idle { state.say("Cancel/finish active transfer before refreshing its source."); }
                else if state.control.apply(Action::Resolve).resolve {
                    state.plan=None; state.approval=None; let id=arg.to_string(); let e=self.engine.clone();
                    self.metadata_cancel=self.cancel.child_token(); let token=self.metadata_cancel.clone();
                    self.metadata=Some(spawn(self.tx.clone(),async move { Message::Notice(e.refresh_source(&id,token).await.map(|_|"Source verified and refreshed. Resume explicitly; no payload started.".into())) }));
                }
            }
            "/doctor" => {
                if state.control.apply(Action::Resolve).resolve {
                    state.plan=None; state.approval=None; self.metadata_cancel=self.cancel.child_token(); let token=self.metadata_cancel.clone();
                    self.metadata=Some(spawn(self.tx.clone(),async move { Message::Notice(Ok(dl_core::media::doctor(&dl_core::media::Tools::default(),&token).await.to_string())) }));
                }
            }
            _ => state.say("Unknown/incomplete command. /help lists exact commands; no natural-language execution."),
        }
        state.refresh(&self.engine)?;
        Ok(())
    }
    fn save_edit(&mut self, state: &mut State, kind: Edit, text: String) -> Result<(), Fault> {
        match kind {
            Edit::Link => self.command(state, text)?,
            Edit::Import(site) => {
                // Only a path is accepted. Core/CLI bounded parsing never echoes cookie values.
                if text.trim() == "-" || !std::path::Path::new(text.trim()).is_file() {
                    return Err(Fault::new(
                        "INVALID_ARGUMENT",
                        "tui",
                        "Choose a regular cookie file; stdin and special files are not accepted",
                    ));
                }
                let value = super::read_input(text.trim())?;
                let cookies = serde_json::from_value(value).map_err(|_| {
                    Fault::new(
                        "INVALID_ARGUMENT",
                        "tui",
                        "Expected a scoped cookie array; values are not echoed",
                    )
                })?;
                self.engine.import_site_session(&site, cookies)?;
                state.say("Scoped session imported. Remote authentication is not checked.");
                state.refresh(&self.engine)?;
            }
            kind => {
                if state.control.metadata_busy() {
                    state.say("Finish metadata work before changing options.");
                    return Ok(());
                }
                let mut options = state.options.clone();
                match kind {
                    Edit::Output if !text.trim().is_empty() => options.output = text.into(),
                    Edit::Budget => {
                        options.max_bytes = text.parse().map_err(|_| {
                            Fault::new(
                                "INVALID_ARGUMENT",
                                "tui",
                                "Budget must be positive integer bytes",
                            )
                        })?
                    }
                    Edit::Connections => {
                        options.connections = text.parse().map_err(|_| {
                            Fault::new("INVALID_ARGUMENT", "tui", "Connections must be 1..32")
                        })?
                    }
                    _ => {
                        return Err(Fault::new(
                            "INVALID_ARGUMENT",
                            "tui",
                            "Value cannot be empty",
                        ));
                    }
                }
                options.validate()?;
                state.invalidate();
                state.options = options;
                state.say("Session setting updated; previous confirmation invalidated.");
            }
        }
        Ok(())
    }
    fn key(&mut self, state: &mut State, key: crossterm::event::KeyEvent) -> Result<(), Fault> {
        if key.kind != KeyEventKind::Press {
            return Ok(());
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit(state);
            return Ok(());
        }
        if let KeyCode::F(n @ 1..=6) = key.code {
            state.navigate(
                [
                    Page::Source,
                    Page::Jobs,
                    Page::History,
                    Page::Accounts,
                    Page::Settings,
                    Page::Help,
                ][usize::from(n - 1)],
            );
            state.editing = None;
            return Ok(());
        }
        if let Some((kind, mut text)) = state.editing.take() {
            match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => self.save_edit(state, kind, text)?,
                KeyCode::Backspace => {
                    text.pop();
                    state.editing = Some((kind, text));
                }
                KeyCode::Char(c) => {
                    append_input(&mut text, &c.to_string());
                    state.editing = Some((kind, text));
                }
                _ => state.editing = Some((kind, text)),
            }
            return Ok(());
        }
        match key.code {
            KeyCode::Char('q') => self.quit(state),
            KeyCode::Char('/') => state.editing = Some((Edit::Link, "/".into())),
            KeyCode::Char('n') => {
                state.navigate(Page::Source);
                state.editing = Some((Edit::Link, String::new()));
            }
            KeyCode::Esc => {
                if state.control.phase() == Phase::Ready {
                    state.control.apply(Action::Back);
                    state.plan = None;
                    state.approval = None;
                } else if state.control.metadata_busy()
                    || state.control.transfer() != Transfer::Idle
                {
                    self.cancel(state);
                } else if let Some(view) = state.back.pop() {
                    state.view = Some(view);
                    state.image = None;
                    state.control.apply(Action::Restore);
                }
            }
            KeyCode::Enter if state.control.phase() == Phase::Ready => self.confirm(state),
            _ => self.page_key(state, key.code)?,
        }
        Ok(())
    }
    fn page_key(&mut self, state: &mut State, key: KeyCode) -> Result<(), Fault> {
        let delta = match key {
            KeyCode::Down | KeyCode::Char('j') => Some(1isize),
            KeyCode::Up | KeyCode::Char('k') => Some(-1),
            _ => None,
        };
        if state.page != Page::Source
            && let Some(delta) = delta
        {
            let count = match state.page {
                Page::Jobs => state.jobs.len(),
                Page::History => state.tasks.len(),
                Page::Accounts => 3,
                _ => 0,
            };
            if count > 0 {
                state.cursor = (state.cursor as isize + delta).rem_euclid(count as isize) as usize;
            }
            return Ok(());
        }
        match state.page {
            Page::Jobs => {
                if let Some(job) = state.jobs.get(state.cursor).cloned() {
                    match key {
                        KeyCode::Char('r') | KeyCode::Enter => {
                            state.approve_recovery(Approval::Retry(job.id))
                        }
                        KeyCode::Char('c') => self.cancel_job(state, &job.id)?,
                        _ => {}
                    }
                }
            }
            Page::History => {
                if let Some(task) = state.tasks.get(state.cursor).cloned() {
                    match key {
                        KeyCode::Char('r') | KeyCode::Enter => {
                            state.approve_recovery(Approval::Resume(task.id))
                        }
                        KeyCode::Char('f') => {
                            self.command(state, format!("/refresh {}", task.id))?
                        }
                        _ => {}
                    }
                }
            }
            Page::Accounts => {
                let site = SITES[state.cursor.min(2)];
                match key {
                    KeyCode::Char('l') => self.command(state, format!("/login {site}"))?,
                    KeyCode::Char('i') => self.command(state, format!("/import {site}"))?,
                    KeyCode::Char('x') => self.command(state, format!("/clear {site}"))?,
                    _ => {}
                }
            }
            Page::Source | Page::Settings => {
                if state.control.metadata_busy() {
                    return Ok(());
                }
                if state.control.phase() == Phase::Ready
                    && !matches!(key, KeyCode::Char('o' | 'b' | 'c' | 'u' | 'v'))
                {
                    return Ok(());
                }
                match key {
                    KeyCode::Char('o') => {
                        state.editing = Some((
                            Edit::Output,
                            state.options.output.to_string_lossy().into_owned(),
                        ))
                    }
                    KeyCode::Char('b') => {
                        state.editing = Some((Edit::Budget, state.options.max_bytes.to_string()))
                    }
                    KeyCode::Char('c') => {
                        state.editing =
                            Some((Edit::Connections, state.options.connections.to_string()))
                    }
                    KeyCode::Char('u') => {
                        state.invalidate();
                        state.options.allow_unknown = !state.options.allow_unknown;
                    }
                    KeyCode::Char('v') => {
                        state.invalidate();
                        state.options.quality = match state.options.quality {
                            Quality::Balanced => Quality::Small,
                            Quality::Small => Quality::Original,
                            Quality::Original => Quality::Audio,
                            Quality::Audio => Quality::Balanced,
                        };
                        state.options.variant = None;
                        if let Some(view) = &mut state.view {
                            view.cursor = default_cursor(&view.probe, &state.options);
                        }
                    }
                    _ if state.page == Page::Source => {
                        if let Some(delta) = delta
                            && let Some(view) = &mut state.view
                        {
                            let n = view
                                .probe
                                .entries
                                .len()
                                .max(view.probe.variants.len())
                                .max(1);
                            view.cursor =
                                (view.cursor as isize + delta).rem_euclid(n as isize) as usize;
                        }
                        match key {
                            KeyCode::Char(' ') => {
                                if let Some(view) = &mut state.view
                                    && !view.probe.entries.is_empty()
                                    && !view.selected.remove(&view.cursor)
                                {
                                    view.selected.insert(view.cursor);
                                }
                            }
                            KeyCode::Char('a') => {
                                if let Some(view) = &mut state.view {
                                    view.selected = (0..view.probe.entries.len()).collect();
                                }
                            }
                            KeyCode::Enter => {
                                if let Some(view) = &state.view {
                                    if let Some(entry) = view.probe.entries.get(view.cursor) {
                                        self.probe(
                                            state,
                                            None,
                                            None,
                                            Some((view.probe.id.clone(), entry.id.clone())),
                                        );
                                    } else {
                                        self.plan(state);
                                    }
                                }
                            }
                            KeyCode::Char('d') => self.plan(state),
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            Page::Help => {}
        }
        Ok(())
    }
}

pub async fn run(
    engine: Engine,
    url: Option<String>,
    probe: Option<String>,
    options: Options,
    cancel: CancellationToken,
) -> Result<Value, Fault> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(Fault::new(
            "TERMINAL_REQUIRED",
            "tui",
            "Use explicit JSON/CLI commands without a terminal",
        ));
    }
    options.validate()?;
    enable_raw_mode().map_err(|e| Fault::io("tui", e))?;
    let session = Session;
    execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste)
        .map_err(|e| Fault::io("tui", e))?;
    let mut terminal =
        Terminal::new(CrosstermBackend::new(io::stdout())).map_err(|e| Fault::io("tui", e))?;
    let (tx, mut rx) = mpsc::channel(16);
    let mut runtime = Runtime {
        engine: Arc::new(engine),
        cancel: cancel.clone(),
        tx,
        metadata_cancel: cancel.child_token(),
        transfer_cancel: cancel.child_token(),
        preview_cancel: cancel.child_token(),
        metadata: None,
        transfer: None,
        preview: None,
    };
    let mut state = State {
        control: Control::default(),
        page: Page::Source,
        view: None,
        back: vec![],
        image: None,
        plan: None,
        approval: None,
        options,
        status:
            "Paste a link to begin. /help lists commands; existing jobs never start automatically."
                .into(),
        progress: String::new(),
        editing: None,
        plain: std::env::var_os("NO_COLOR").is_some()
            || std::env::var("TERM").is_ok_and(|t| t == "dumb"),
        journal: VecDeque::new(),
        jobs: vec![],
        selected_job: None,
        tasks: vec![],
        accounts: vec![],
        cursor: 0,
        queue: VecDeque::new(),
        active_job: None,
        last: None,
        last_error: None,
    };
    state.refresh(&runtime.engine)?;
    if url.is_some() || probe.is_some() {
        runtime.probe(&mut state, url, probe, None);
    } else {
        state.editing = Some((Edit::Link, String::new()));
    }
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    let result=async{
        loop {
            if state.control.can_exit(){break Ok(());}
            if cancel.is_cancelled() && !state.control.closing() {runtime.quit(&mut state);}
            runtime.pump(&mut state);
            debug_assert_eq!(usize::from(state.control.pending()),state.queue.len());
            terminal.draw(|frame|render::draw(frame,&state)).map_err(|e|Fault::io("tui",e))?;
            tokio::select! {
                _=cancel.cancelled(),if !state.control.closing()=>runtime.quit(&mut state),
                _=tick.tick()=>{
                    state.refresh(&runtime.engine)?;
                    state.update_progress(&runtime.engine);
                }
                message=rx.recv()=>if let Some(message)=message{runtime.message(&mut state,message).await;},
                event=events.next(),if !state.control.closing()=>{
                    match event {
                        Some(Ok(Event::Key(key)))=>if let Err(error)=runtime.key(&mut state,key){state.error(error);},
                        Some(Ok(Event::Paste(text)))=>{
                            if state.editing.is_none(){state.editing=Some((Edit::Link,String::new()));}
                            if let Some((_,buffer))=&mut state.editing{append_input(buffer,&text);}
                        }
                        Some(Ok(_))=>{},Some(Err(error))=>break Err(Fault::io("tui",error)),None=>runtime.quit(&mut state),
                    }
                }
            }
        }
    }.await;
    runtime.metadata_cancel.cancel();
    runtime.transfer_cancel.cancel();
    runtime.preview_cancel.cancel();
    for job in [runtime.metadata, runtime.transfer, runtime.preview]
        .into_iter()
        .flatten()
    {
        let _ = job.await;
    }
    drop(terminal);
    drop(session);
    result?;
    if let Some(error) = state.last_error {
        return Err(error);
    }
    // Closing a multi-job session is not a claim that every queued job finished.
    Ok(
        json!({"status":"closed", "last_completed_result":state.last,
        "queued_in_session":state.queue.len(), "queued_job_ids":state.queue}),
    )
}
