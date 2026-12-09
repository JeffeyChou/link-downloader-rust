use super::*;
pub(super) fn image_lines(
    image: &Preview,
    width: u16,
    height: u16,
    plain: bool,
) -> Vec<Line<'static>> {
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

fn source(frame: &mut ratatui::Frame, state: &State, area: ratatui::layout::Rect) {
    let panels =
        Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)]).split(area);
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
}

fn rows(
    frame: &mut ratatui::Frame,
    area: ratatui::layout::Rect,
    title: &str,
    rows: Vec<String>,
    cursor: usize,
) {
    let block = Block::bordered().title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut selected = ListState::default()
        .with_selected((!rows.is_empty()).then_some(cursor.min(rows.len().saturating_sub(1))));
    frame.render_stateful_widget(
        List::new(rows.into_iter().map(|row| ListItem::new(clean(row))))
            .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
            .highlight_symbol("› "),
        inner,
        &mut selected,
    );
}
// Composer content is transient. Mask URL query/fragment and userinfo in the
// rendered screen; never put the raw input into the journal or exit JSON.
fn composer(text: &str) -> String {
    let mut out = String::new();
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        if let Some((scheme, rest)) = word.split_once("://") {
            let head = rest.split(['?', '#']).next().unwrap_or("");
            let head = head.rsplit_once('@').map_or(head, |(_, host)| host);
            out.push_str(&format!("{scheme}://{head}"));
            if rest.contains(['?', '#']) {
                out.push_str(" [parameters hidden]");
            }
        } else {
            out.push_str(word);
        }
    }
    clean(out)
}
pub(super) fn draw(frame: &mut ratatui::Frame, state: &State) {
    let area = frame.area();
    if area.width < 35 || area.height < 12 {
        frame.render_widget(
            Paragraph::new("Resize terminal to at least 35×12. Ctrl+C exits."),
            area,
        );
        return;
    }
    let regions = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(4),
        Constraint::Length(3),
        Constraint::Length(3),
        Constraint::Length(2),
    ])
    .split(area);
    let active = match state.page {
        Page::Source => "Download",
        Page::Jobs => "Queue",
        Page::History => "History",
        Page::Accounts => "Accounts",
        Page::Settings => "Settings",
        Page::Help => "Help",
    };
    frame.render_widget(
        Paragraph::new(vec![
            Line::styled(
                format!(
                    "dl / {active} · approved queue {} · transfer {:?}",
                    state.queue.len(),
                    state.control.transfer()
                ),
                Style::default()
                    .fg(if state.plain {
                        Color::Reset
                    } else {
                        Color::Cyan
                    })
                    .add_modifier(Modifier::BOLD),
            ),
            Line::raw("F1 Download  F2 Queue  F3 History  F4 Accounts  F5 Settings  F6 Help"),
        ]),
        regions[0],
    );
    // Readiness must never be hidden behind a different page.
    if state.control.phase() == Phase::Ready && matches!(state.approval, Some(Approval::Batch)) {
        source(frame, state, regions[1]);
    } else if state.control.phase() == Phase::Ready {
        let action = match &state.approval {
            Some(Approval::Retry(id)) => format!("Run/retry job {id}"),
            Some(Approval::Resume(id)) => format!("Resume/verify task {id}"),
            Some(Approval::Clear(site)) => {
                format!("Clear {site} session locally. Not remote logout or secure erasure.")
            }
            _ => "No action".into(),
        };
        frame.render_widget(
            Paragraph::new(action)
                .wrap(Wrap { trim: false })
                .block(Block::bordered().title("Confirm action – Enter confirms, Esc discards")),
            regions[1],
        );
    } else {
        match state.page {
            Page::Source=>if state.view.is_some(){source(frame,state,regions[1]);}else{frame.render_widget(Paragraph::new("Download workbench\n\nPaste one link below and press Enter.\nInspect formats/images, then explicitly confirm a plan.\n\nDownloads run while you prepare the next link.\nExisting queued jobs are never started just by opening this UI.\n\nNo embedded model. /help lists exact commands.").wrap(Wrap{trim:false}).block(Block::bordered().title("Welcome")),regions[1]);},
            Page::Jobs=>{
                let panels=Layout::vertical([Constraint::Percentage(65),Constraint::Percentage(35)]).split(regions[1]);
                rows(frame,panels[0],"Durable jobs (latest 100) · r/Enter confirm retry · c cancel",state.jobs.iter().map(|job|format!("{} · {:?} · {}",job.id,job.status,job.operation)).collect(),state.cursor);
                let selected=state.selected_job.as_ref().filter(|j|state.jobs.get(state.cursor).is_some_and(|row|row.id==j.id));
                let details=selected.map(|j|{
                    let error=j.result.as_ref().and_then(|r|r.get("error"));
                    format!("Task: {} · Batch: {}\n{} {}",j.task_id.as_deref().unwrap_or("–"),j.batch_id.as_deref().unwrap_or("–"),error.and_then(|e|e.get("code")).and_then(Value::as_str).unwrap_or(""),error.and_then(|e|e.get("message")).and_then(Value::as_str).unwrap_or("Enter confirms explicit run/retry. Completed jobs are not downloaded again."))
                }).unwrap_or_else(||"Select a job; details load from the same private state.".into());
                frame.render_widget(Paragraph::new(clean(details)).wrap(Wrap{trim:false}),panels[1]);
            }
            Page::History=>{
                let panels=Layout::vertical([Constraint::Percentage(65),Constraint::Percentage(35)]).split(regions[1]);
                rows(frame,panels[0],"Persisted tasks · r/Enter resume/verify · f refresh source",state.tasks.iter().map(|task|format!("{} · {:?} · {}",task.id,task.status,task.path.file_name().unwrap_or_default().to_string_lossy())).collect(),state.cursor);
                let details=state.tasks.get(state.cursor).map(|task|format!("Output: {}\nArtifacts: {}\n{}",clean(task.path.display()),task.artifacts.len(),task.artifacts.iter().map(|a|format!("{} B · SHA-256 {}",a.size,a.sha256)).collect::<Vec<_>>().join("\n"))).unwrap_or_else(||"No tasks yet".into());
                frame.render_widget(Paragraph::new(details).wrap(Wrap{trim:false}),panels[1]);
            }
            Page::Accounts=>rows(frame,regions[1],"Scoped accounts · l login instructions · i import file · x confirm clear",state.accounts.iter().map(|a|format!("{} · stored {} / unexpired {} · authentication NOT CHECKED",a["site"].as_str().unwrap_or(""),a["stored_cookies"],a["unexpired_cookies"])).chain(["Only Douyin / Xiaohongshu / Yuanbao sessions here. No automatic old-account reuse.".into(),"YouTube uses optional yt-dlp; these cookies never enter that process.".into()]).collect(),state.cursor),
            Page::Settings=>frame.render_widget(Paragraph::new(format!("Session settings (do not mutate existing plans/jobs)\n\no  Output: {}\nb  Content budget: {} bytes\nc  Connections: {} (1..32)\nv  Quality: {:?}\nu  Allow unknown sizes: {}\n\nBalanced caps at 1080p. Original is explicit.\nChanging settings invalidates the current confirmation.\n/save-settings persists defaults; /load-settings restores them.\nPlain dl loads saved defaults; explicit tui flags start fresh.\n/doctor checks tools; never installs them.",clean(state.options.output.display()),state.options.max_bytes,state.options.connections,state.options.quality,state.options.allow_unknown)).wrap(Wrap{trim:false}).block(Block::bordered().title("Settings")),regions[1]),
            Page::Help=>frame.render_widget(Paragraph::new("n new link · / command input · Esc leave input/back/cancel · q quit\nSource: ↑↓/jk move · Space select · a select displayed entries · d plan selection\nEnter: expand / plan / confirm (separate steps). Empty selection is never all.\n/jobs, /tasks: jobs · /history: files · /accounts · /settings · /new\n/retry JOB: confirm same bindings · /resume TASK: confirm same task\n/cancel [JOB]: checkpoint, never delete partials\n/refresh TASK: explicit verified source refresh, no payload\n/login SITE · /import SITE (private JSON FILE path) · /clear SITE (confirm)\n/save-settings · /load-settings · /doctor · /help · /quit\n\nClose cancels active work and saves queued jobs; no hidden worker survives.\nRestart: choose jobs explicitly. No automatic retries or account login.\nLive rates / ETA are not inferred from durable-byte counts.").wrap(Wrap{trim:false}).block(Block::bordered().title("Commands & recovery")),regions[1]),
        }
    }
    let recent = state
        .journal
        .iter()
        .rev()
        .take(2)
        .rev()
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    frame.render_widget(
        Paragraph::new(if recent.is_empty() {
            clean(&state.status)
        } else {
            recent
        })
        .wrap(Wrap { trim: false }),
        regions[2],
    );
    let prompt = if let Some((kind, text)) = &state.editing {
        let label = match kind {
            Edit::Link => "Link / command",
            Edit::Output => "Output directory",
            Edit::Budget => "Budget bytes",
            Edit::Connections => "Connections",
            Edit::Import(_) => "Cookie FILE path (replaces scoped snapshot)",
        };
        format!("{label} › {}", composer(text))
    } else {
        "n: add link · /: command · Enter: select/confirm · Esc: back/cancel".into()
    };
    frame.render_widget(
        Paragraph::new(prompt)
            .wrap(Wrap { trim: false })
            .block(Block::bordered().title(if state.editing.is_some() {
                "Input · Enter submit · Esc leave · URL parameters hidden"
            } else {
                "Input (press n or /)"
            })),
        regions[3],
    );
    frame.render_widget(
        Paragraph::new(format!(
            "{}\nUnknown sizes={} · quality={:?} · Esc leaves input · Ctrl+C closes",
            clean(&state.progress),
            state.options.allow_unknown,
            state.options.quality
        )),
        regions[4],
    );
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
