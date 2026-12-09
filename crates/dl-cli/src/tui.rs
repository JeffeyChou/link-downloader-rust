use crossterm::{
    event::{Event, EventStream, KeyCode, KeyEventKind, KeyModifiers},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use dl_core::{
    Engine,
    batch::{BatchPlan, BatchResult},
    model::{Fault, Options, Probe, Quality, Source, Status},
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
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    future::Future,
    io::{self, IsTerminal},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::mpsc, task::JoinHandle};
use tokio_util::sync::CancellationToken;

enum Input {
    Cancel,
    Tick,
    Message(Option<Message>),
    Event(Option<io::Result<Event>>),
}
struct Session;
impl Drop for Session {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
    }
}
#[derive(Clone)]
struct View {
    probe: Probe,
    cursor: usize,
    selected: BTreeSet<usize>,
}
#[derive(Clone, Copy)]
enum Edit {
    Output,
    Budget,
}
struct State {
    view: Option<View>,
    back: Vec<View>,
    image: Option<Preview>,
    plan: Option<BatchPlan>,
    options: Options,
    status: String,
    progress: String,
    editing: Option<(Edit, String)>,
    plain: bool,
}
enum Message {
    Probe(Result<Probe, Fault>, bool),
    Image(String, Result<Preview, Fault>),
    Plan(Result<BatchPlan, Fault>),
    Done(Result<BatchResult, Fault>),
}
fn spawn(
    tx: mpsc::Sender<Message>,
    future: impl Future<Output = Message> + Send + 'static,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let message = future.await;
        let _ = tx.send(message).await;
    })
}
fn clean(text: impl ToString) -> String {
    text.to_string()
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}
fn describe_error(error: &Fault) -> String {
    format!(
        "{} · {} · task={} batch={} {}",
        error.code,
        error.message,
        error.task_id.as_deref().unwrap_or("–"),
        error.batch_id.as_deref().unwrap_or("–"),
        error.cause_chain.join("; ")
    )
}
fn default_cursor(probe: &Probe, options: &Options) -> usize {
    dl_core::media::select(probe, options)
        .ok()
        .and_then(|v| {
            probe
                .variants
                .iter()
                .position(|candidate| candidate.id == v.id)
        })
        .unwrap_or_else(|| {
            probe
                .variants
                .iter()
                .position(|v| !v.audio_only && v.height.unwrap_or(0) <= 1080)
                .unwrap_or(0)
        })
}
fn image_lines(image: &Preview, width: u16, height: u16, plain: bool) -> Vec<Line<'static>> {
    if width == 0 || height == 0 || image.width == 0 || image.height == 0 {
        return vec![];
    }
    let scale = (f64::from(width) / f64::from(image.width))
        .min(f64::from(height) * 2.0 / f64::from(image.height));
    let columns = (f64::from(image.width) * scale).floor().max(1.0) as u32;
    let rows = (f64::from(image.height) * scale / 2.0).floor().max(1.0) as u32;
    let pixel = |x: u32, y: u32| {
        let x = x.min(image.width - 1);
        let y = y.min(image.height - 1);
        let i = ((y * image.width + x) * 4) as usize;
        let a = u16::from(image.rgba[i + 3]);
        [
            u8::try_from(u16::from(image.rgba[i]) * a / 255).unwrap_or(0),
            u8::try_from(u16::from(image.rgba[i + 1]) * a / 255).unwrap_or(0),
            u8::try_from(u16::from(image.rgba[i + 2]) * a / 255).unwrap_or(0),
        ]
    };
    (0..rows)
        .map(|row| {
            Line::from(
                (0..columns)
                    .map(|col| {
                        let x = col * image.width / columns;
                        let top = pixel(x, row * 2 * image.height / (rows * 2));
                        let bottom = pixel(x, (row * 2 + 1) * image.height / (rows * 2));
                        if plain {
                            let luminance =
                                (u32::from(top[0]) * 3 + u32::from(top[1]) * 6 + u32::from(top[2]))
                                    / 10;
                            let chars = b" .:-=+*#%@";
                            Span::raw((chars[(luminance * 9 / 255) as usize] as char).to_string())
                        } else {
                            Span::styled(
                                "▀",
                                Style::default()
                                    .fg(Color::Rgb(top[0], top[1], top[2]))
                                    .bg(Color::Rgb(bottom[0], bottom[1], bottom[2])),
                            )
                        }
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .collect()
}
fn draw(frame: &mut ratatui::Frame, state: &State, busy: bool) {
    let area = frame.area();
    if area.width < 35 || area.height < 12 {
        frame.render_widget(
            Paragraph::new("Resize terminal to at least 35×12. q exits."),
            area,
        );
        return;
    }
    let regions = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(5),
        Constraint::Length(3),
        Constraint::Length(3),
    ])
    .split(area);
    let title = state
        .view
        .as_ref()
        .map(|v| v.probe.name.as_str())
        .unwrap_or("Resolving source");
    frame.render_widget(
        Paragraph::new(format!(
            "dl · {}{}",
            clean(title),
            if busy { " · working" } else { "" }
        )),
        regions[0],
    );
    let panels = Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(regions[1]);
    let left = Block::bordered().title(if state.plan.is_some() {
        "Confirm plan – Enter executes, Esc returns"
    } else {
        "Selection"
    });
    let inside = left.inner(panels[0]);
    frame.render_widget(left, panels[0]);
    if let Some(plan) = &state.plan {
        let mut lines = vec![
            Line::raw(format!(
                "{} files · {} known bytes · {} unknown",
                plan.plans.len(),
                plan.known_bytes,
                plan.unknown_items
            )),
            Line::raw(format!("Batch cap: {} bytes", plan.max_bytes)),
            Line::raw(clean(state.options.output.display())),
        ];
        lines.extend(
            plan.plans
                .iter()
                .map(|p| Line::raw(format!("• {}", clean(&p.name)))),
        );
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inside);
    } else if let Some(view) = &state.view {
        let rows: Vec<ListItem> = if !view.probe.entries.is_empty() {
            view.probe
                .entries
                .iter()
                .enumerate()
                .map(|(i, e)| {
                    ListItem::new(format!(
                        "[{}] {}",
                        if view.selected.contains(&i) { 'x' } else { ' ' },
                        clean(&e.title)
                    ))
                })
                .collect()
        } else if !view.probe.variants.is_empty() {
            view.probe
                .variants
                .iter()
                .map(|v| {
                    ListItem::new(format!(
                        "{} {} · {}",
                        if v.supported() { " " } else { "!" },
                        clean(&v.label),
                        v.size
                            .map(|n| format!("{n} bytes"))
                            .unwrap_or("size unknown".into())
                    ))
                })
                .collect()
        } else {
            vec![ListItem::new(format!(
                "{} · {}",
                clean(&view.probe.name),
                view.probe
                    .size
                    .map(|n| format!("{n} bytes"))
                    .unwrap_or("size unknown".into())
            ))]
        };
        let mut selection = ListState::default().with_selected(Some(view.cursor));
        frame.render_stateful_widget(
            List::new(rows)
                .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
                .highlight_symbol("› "),
            inside,
            &mut selection,
        );
    }
    let right = Block::bordered().title("Image preview");
    let image_area = right.inner(panels[1]);
    frame.render_widget(right, panels[1]);
    if let Some(image) = &state.image {
        frame.render_widget(
            Paragraph::new(image_lines(
                image,
                image_area.width,
                image_area.height,
                state.plain,
            )),
            image_area,
        );
    } else {
        frame.render_widget(
            Paragraph::new("No preview available yet.\nDownloads do not depend on previews."),
            image_area,
        );
    }
    let details = if let Some((edit, text)) = &state.editing {
        format!(
            "{}: {}  [Enter saves, Esc cancels]",
            match edit {
                Edit::Output => "Output directory",
                Edit::Budget => "Budget in bytes",
            },
            clean(text)
        )
    } else {
        format!("{}\n{}", clean(&state.status), clean(&state.progress))
    };
    frame.render_widget(
        Paragraph::new(details).wrap(Wrap { trim: false }),
        regions[2],
    );
    frame.render_widget(Paragraph::new(format!("↑↓/jk move · Space select · a all · Enter open/plan · d plan selection\no output · b byte cap · u unknown={} · v {:?} · Esc back/cancel · q quit",state.options.allow_unknown,state.options.quality)).wrap(Wrap{trim:false}),regions[3]);
}
async fn selected_plan(
    engine: Arc<Engine>,
    view: View,
    mut options: Options,
    cancel: CancellationToken,
) -> Result<BatchPlan, Fault> {
    let ids = if view.probe.content_type == "application/x-dl-collection" {
        if view.selected.is_empty() {
            return Err(Fault::new(
                "SELECTION_REQUIRED",
                "tui",
                "Select at least one entry with Space; empty never means all",
            ));
        }
        options.variant = None;
        let mut ids = vec![];
        for index in view.selected {
            if cancel.is_cancelled() {
                return Err(Fault::cancelled());
            }
            let entry = &view.probe.entries[index];
            ids.push(
                engine
                    .expand(&view.probe.id, &entry.id, cancel.child_token())
                    .await?
                    .id,
            );
        }
        ids
    } else {
        if let Some(variant) = view.probe.variants.get(view.cursor) {
            options.variant = Some(variant.id.clone());
        }
        vec![view.probe.id]
    };
    engine.plan_batch(&ids, options)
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
            "Use JSON commands without a terminal; image TUI requires a TTY",
        ));
    }
    options.validate()?;
    enable_raw_mode().map_err(|e| Fault::io("tui", e))?;
    let session = Session;
    execute!(io::stdout(), EnterAlternateScreen).map_err(|e| Fault::io("tui", e))?;
    let mut terminal =
        Terminal::new(CrosstermBackend::new(io::stdout())).map_err(|e| Fault::io("tui", e))?;
    let engine = Arc::new(engine);
    let initial_tasks: BTreeSet<_> = engine.tasks()?.into_iter().map(|t| t.id).collect();
    let (tx, mut rx) = mpsc::channel(16);
    let mut active_cancel = cancel.child_token();
    let mut preview_cancel = cancel.child_token();
    let mut preview_job: Option<JoinHandle<()>> = None;
    let e = engine.clone();
    let token = active_cancel.clone();
    let mut work = Some(spawn(tx.clone(), async move {
        let result = if let Some(id) = probe {
            e.saved_probe(&id)
        } else {
            e.probe(Source::url(url.unwrap_or_default()), token).await
        };
        Message::Probe(result, false)
    }));
    let mut state = State {
        view: None,
        back: vec![],
        image: None,
        plan: None,
        options,
        status: "Probing…".into(),
        progress: String::new(),
        editing: None,
        plain: std::env::var_os("NO_COLOR").is_some()
            || std::env::var("TERM").is_ok_and(|term| term == "dumb"),
    };
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(150));
    let mut busy = true;
    let mut quitting = false;
    let mut last = None;
    let mut last_error: Option<Fault> = None;
    let result=async{
 loop{
  if quitting&&!busy{break if let Some(error)=last_error.take(){Err(error)}else{Ok(last.take().unwrap_or(json!({"status":"closed","completed":false})))};}
  terminal.draw(|frame|draw(frame,&state,busy)).map_err(|e|Fault::io("tui",e))?;
  let input = tokio::select! {
    _ = cancel.cancelled(), if !quitting => Input::Cancel,
    _ = tick.tick() => Input::Tick,
    message = rx.recv() => Input::Message(message),
    event = events.next(), if !quitting => Input::Event(event),
  };
  match input {
   Input::Cancel=>{quitting=true;active_cancel.cancel();},
   Input::Tick=>{
    if busy{let tasks=engine.tasks()?;state.progress=tasks.iter().filter(|t|!initial_tasks.contains(&t.id)&&matches!(t.status,Status::Downloading|Status::Finalizing)).take(2).filter_map(|t|engine.progress(&t.id).ok()).map(|p|format!("{}: {} durable bytes",&p.id[..8],p.durable_bytes)).collect::<Vec<_>>().join(" · ");}
   }
   Input::Message(message)=>{let Some(message)=message else{break Err(Fault::new("TUI_ERROR","tui","Worker channel closed"));};
    match message{
     Message::Image(id,result)=>{if state.view.as_ref().is_some_and(|v|v.probe.id==id)&&let Ok(image)=result{state.image=Some(image);}}
     Message::Probe(result,push)=>{busy=false;match result{Ok(probe)=>{
      if push&&let Some(view)=state.view.take(){state.back.push(view);}
      let cursor=default_cursor(&probe,&state.options);let id=probe.id.clone();let has_preview=probe.preview;state.view=Some(View{probe,cursor,selected:BTreeSet::new()});state.image=None;state.plan=None;state.status="Choose a format or expand an entry; Enter creates a plan, never starts immediately.".into();last_error=None;
      preview_cancel.cancel();if let Some(job)=preview_job.take(){let _=job.await;}preview_cancel=cancel.child_token();
      if has_preview{let e=engine.clone();let token=preview_cancel.clone();preview_job=Some(spawn(tx.clone(),async move{let result=e.preview(&id,token).await;Message::Image(id,result)}));}
     },Err(error)=>{state.status=describe_error(&error);last_error=Some(error);}}}
     Message::Plan(result)=>{busy=false;match result{Ok(plan)=>{state.plan=Some(plan);state.status="Review total size/output. Enter confirms download.".into();last_error=None;},Err(error)=>{state.status=describe_error(&error);last_error=Some(error);}}}
     Message::Done(result)=>{busy=false;match result{Ok(done)=>{state.status=format!("Completed {} files. {} bytes charged. q returns the result.",done.tasks.len(),done.charged_bytes);last=Some(json!(done));state.plan=None;last_error=None;},Err(error)=>{state.status=describe_error(&error);last_error=Some(error);}}}
    }
   }
   Input::Event(event)=>{
    let Some(event)=event else{quitting=true;active_cancel.cancel();continue;};let event=event.map_err(|e|Fault::io("tui",e))?;let Event::Key(key)=event else{continue;};if key.kind!=KeyEventKind::Press{continue;}
    if key.modifiers.contains(KeyModifiers::CONTROL)&&key.code==KeyCode::Char('c'){quitting=true;active_cancel.cancel();continue;}
    if let Some((kind,text))=&mut state.editing{
     match key.code{KeyCode::Esc=>state.editing=None,KeyCode::Backspace=>{text.pop();},KeyCode::Char(c)if !c.is_control()=>text.push(c),KeyCode::Enter=>{
      match kind{Edit::Output=>{if !text.is_empty(){state.options.output=text.clone().into();state.editing=None;}},Edit::Budget=>{if let Ok(n)=text.parse::<u64>()&&n>0{state.options.max_bytes=n;state.editing=None;}else{state.status="Budget must be a positive integer in bytes".into();}}}
     },_=>{}}continue;
    }
    if key.code==KeyCode::Char('q'){quitting=true;active_cancel.cancel();continue;}
    if busy{if key.code==KeyCode::Esc{active_cancel.cancel();state.status="Cancelling; waiting for durable checkpoints…".into();}continue;}
    if state.plan.is_some(){match key.code{
     KeyCode::Esc=>state.plan=None,
     KeyCode::Enter=>{let id=state.plan.as_ref().unwrap().id.clone();let e=engine.clone();active_cancel=cancel.child_token();let token=active_cancel.clone();work=Some(spawn(tx.clone(),async move{Message::Done(e.execute_batch(&id,token).await)}));busy=true;state.status="Downloading selected files…".into();},_=>{}
    }continue;}
    match key.code{
     KeyCode::Char('o')=>state.editing=Some((Edit::Output,state.options.output.to_string_lossy().into_owned())),
     KeyCode::Char('b')=>state.editing=Some((Edit::Budget,state.options.max_bytes.to_string())),
     KeyCode::Char('u')=>state.options.allow_unknown = !state.options.allow_unknown,
     KeyCode::Char('v')=>{state.options.quality=match state.options.quality{Quality::Balanced=>Quality::Small,Quality::Small=>Quality::Original,Quality::Original=>Quality::Audio,Quality::Audio=>Quality::Balanced};state.options.variant=None;if let Some(view)=&mut state.view{view.cursor=default_cursor(&view.probe,&state.options);}},
     KeyCode::Esc=>{if let Some(view)=state.back.pop(){state.view=Some(view);state.image=None;state.status="Back to collection".into();}},
     KeyCode::Down|KeyCode::Char('j')=>{if let Some(view)=&mut state.view{let n=view.probe.entries.len().max(view.probe.variants.len()).max(1);view.cursor=(view.cursor+1)%n;}},
     KeyCode::Up|KeyCode::Char('k')=>{if let Some(view)=&mut state.view{let n=view.probe.entries.len().max(view.probe.variants.len()).max(1);view.cursor=(view.cursor+n-1)%n;}},
     KeyCode::Char(' ')=>{if let Some(view)=&mut state.view&&!view.probe.entries.is_empty()&&!view.selected.remove(&view.cursor){view.selected.insert(view.cursor);}},
     KeyCode::Char('a')=>{if let Some(view)=&mut state.view{view.selected=(0..view.probe.entries.len()).collect();}},
     KeyCode::Enter|KeyCode::Char('d')=>{if let Some(view)=state.view.clone(){
      let e=engine.clone();active_cancel=cancel.child_token();let token=active_cancel.clone();
      if key.code==KeyCode::Enter&&!view.probe.entries.is_empty(){let id=view.probe.id;let entry=view.probe.entries[view.cursor].id.clone();work=Some(spawn(tx.clone(),async move{Message::Probe(e.expand(&id,&entry,token).await,true)}));}
      else{let options=state.options.clone();work=Some(spawn(tx.clone(),async move{Message::Plan(selected_plan(e,view,options,token).await)}));}busy=true;state.status="Resolving explicit selection and checking budget…".into();
     }},_=>{}
    }
   }
  }
 }
 }.await;
    active_cancel.cancel();
    preview_cancel.cancel();
    if let Some(job) = work {
        let _ = job.await;
    }
    if let Some(job) = preview_job {
        let _ = job.await;
    }
    drop(terminal);
    drop(session);
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn half_block_and_plain_fallback() {
        let image = Preview {
            path: "preview.png".into(),
            width: 1,
            height: 2,
            rgba: vec![255, 0, 0, 255, 0, 0, 255, 255],
        };
        let lines = image_lines(&image, 1, 1, false);
        assert_eq!(lines[0].spans[0].content, "▀");
        assert_eq!(lines[0].spans[0].style.fg, Some(Color::Rgb(255, 0, 0)));
        assert_eq!(lines[0].spans[0].style.bg, Some(Color::Rgb(0, 0, 255)));
        assert_ne!(image_lines(&image, 1, 1, true)[0].spans[0].content, "▀");
    }
}
