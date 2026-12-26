//! One run of the agent, and how its events change the window.

use std::io;
use std::time::{Duration, Instant};

use crossterm::event::Event as TerminalEvent;
use prodip_core::agent::{Agent, Event, Events, Outcome};
use prodip_core::message::{Message, Part, Role};
use prodip_core::tool::ToolOutput;
use prodip_core::{permissions, prompt};
use tokio::sync::mpsc::UnboundedReceiver;

use super::App;
use super::agents::{self, Subagent};
use super::input::{self, Flow};
use super::picture;
use super::question::QuestionDialog;
use super::sessions::{self, Peers, Reaction};
use super::terminal::FullWindow;
use super::text::PicturePlace;
use super::transcript::Item;
use super::view::{PendingPermission, Ui, Window};

/// The most a picture fills, in cells, so the reply under it stays on screen.
const PICTURE_COLUMNS: u16 = 32;
const PICTURE_ROWS: u16 = 9;
const COMPACTED: &str = "Compacted the conversation into a summary.";

/// What a run does: answer a message, run the user's own `!` command, or
/// compact the conversation.
pub enum Job {
    Send(Message),
    Shell(String),
    Compact(String),
}

async fn start(agent: &mut Agent, job: Job, events: &Events) -> prodip_core::Result<Outcome> {
    match job {
        Job::Send(message) => return agent.send(message, events).await,
        Job::Shell(command) => agent.run_user_command(&command, events).await?,
        Job::Compact(focus) => agent.compact(Some(&focus), events).await?,
    }
    Ok(Outcome::Answered)
}

/// One run of the agent. The run is a future borrowed from `app.agent`;
/// leaving the loop drops it, which is how Esc stops a run.
pub async fn run(
    app: &mut App,
    ui: &mut Ui,
    terminal_events: &mut UnboundedReceiver<TerminalEvent>,
    job: Job,
) -> io::Result<()> {
    app.agent.mode = ui.mode;
    ui.working_since = Some(Instant::now());
    ui.scroll = 0;
    let mut ticks = tokio::time::interval(Duration::from_millis(150));
    // The block ends the run's borrow of `app.agent` before finish.
    let result = {
        let agent = &mut app.agent;
        let events = &app.events_sender;
        let run = start(agent, job, events);
        tokio::pin!(run);
        loop {
            tokio::select! {
                result = &mut run => break Some(result),
                Some(event) = app.events.recv() => on_event(ui, event)?,
                Some(terminal_event) = terminal_events.recv() => {
                    if input::on_running_event(ui, &app.peers, terminal_event)? == Flow::Stop {
                        break None;
                    }
                }
                Some(peer_event) = app.peer_events.recv() => {
                    if sessions::on_event(&app.peers, ui, peer_event) == Reaction::Stop {
                        break None;
                    }
                }
                _ = ticks.tick() => tick(&app.peers, ui)?,
            }
        }
    };
    finish(app, ui, result)
}

fn finish(
    app: &mut App,
    ui: &mut Ui,
    result: Option<prodip_core::Result<Outcome>>,
) -> io::Result<()> {
    while let Ok(event) = app.events.try_recv() {
        if !matches!(
            event,
            Event::PermissionNeeded { .. } | Event::Question { .. }
        ) {
            on_event(ui, event)?;
        }
    }
    ui.permission = None;
    if matches!(ui.window, Some(Window::Question(_))) {
        ui.window = None;
    }
    ui.working_since = None;
    ui.routed_provider = app.agent.routed_provider().map(String::from);
    app.peers.publish(ui);
    let item = match result {
        None => Some(Item::Notice("Stopped.".to_string())),
        Some(Ok(Outcome::Answered | Outcome::StepLimit)) => None,
        Some(Ok(Outcome::Denied)) => Some(Item::Notice(
            "Denied. Tell Prodip what to do instead.".to_string(),
        )),
        Some(Ok(Outcome::Blocked(reason))) => {
            Some(Item::Notice(format!("Blocked by a hook: {reason}")))
        }
        Some(Err(error)) => Some(Item::Error(error.to_string())),
    };
    if let Some(item) = item {
        ui.transcript.push(item);
    }
    ui.draw()
}

/// Shows one event from the agent.
pub fn on_event(ui: &mut Ui, event: Event) -> io::Result<()> {
    match event {
        Event::Text(text) => ui.transcript.add_text(&text),
        Event::Reasoning(text) => ui.transcript.add_thinking(&text),
        Event::ToolStarted(call) => ui.transcript.push(Item::Tool { call, output: None }),
        Event::ToolFinished { call_id, output } => {
            show_picture(ui, &output)?;
            ui.transcript.finish_tool(&call_id, output);
        }
        Event::PermissionNeeded { request, reply, .. } => {
            let suggestion = permissions::suggestion(&request, &ui.project_dir);
            ui.permission = Some(PendingPermission::new(request, suggestion, reply));
        }
        Event::Usage(usage) => {
            ui.prompt_tokens = usage.prompt_tokens;
            ui.tokens_estimated = false;
            ui.total_cost += usage.cost;
        }
        Event::Compacted(usage) => {
            ui.total_cost += usage.cost;
            ui.prompt_tokens = 0;
            ui.transcript.push(Item::Notice(COMPACTED.to_string()));
        }
        Event::Notice(text) => ui.transcript.push(Item::Notice(text)),
        Event::Question { questions, reply } => {
            ui.window = Some(Window::Question(QuestionDialog::new(questions, reply)));
        }
        Event::Title(title) => {
            FullWindow::set_title(&format!("prodip · {title}"))?;
            ui.title = Some(title);
        }
        Event::SubagentStarted { .. }
        | Event::Subagent { .. }
        | Event::SubagentFinished { .. }
        | Event::PeerMessage { .. } => return on_other_agent_event(ui, event),
        Event::Checkpoint { .. } => {} // `/undo` and `/rewind` list them.
    }
    ui.draw()
}

/// Events from other agents. A subagent's own work goes to its block and
/// the dashboard; its permission requests and questions are the user's to
/// answer, as the main agent's are. A message from another session is shown
/// as the agent reads it.
fn on_other_agent_event(ui: &mut Ui, event: Event) -> io::Result<()> {
    match event {
        Event::SubagentStarted {
            id,
            name,
            task,
            model,
        } => agents::started(ui, Subagent::new(id, name, task, model)),
        Event::Subagent { id, event } => match *event {
            event @ (Event::PermissionNeeded { .. } | Event::Question { .. }) => {
                return on_event(ui, event);
            }
            event => agents::on_event(ui, &id, event),
        },
        Event::SubagentFinished { id, worktree, .. } => agents::finished(ui, &id, worktree),
        Event::PeerMessage { from, text } => {
            let note = format!("✉ message from {from}: {text}");
            ui.transcript.push(Item::Notice(note));
        }
        _ => {}
    }
    ui.draw()
}

/// The spinner's beat: tells other sessions what this one does, and redraws.
fn tick(peers: &Peers, ui: &mut Ui) -> io::Result<()> {
    peers.publish(ui);
    ui.draw()
}

/// Shows a tool's picture.
fn show_picture(ui: &mut Ui, output: &ToolOutput) -> io::Result<()> {
    if !ui.pictures {
        return Ok(());
    }
    let Some(bytes) = picture::bytes_in(output) else {
        return Ok(());
    };
    show_picture_bytes(ui, &bytes)
}

/// Sends a picture to the terminal and adds a place for it after the last
/// item; terminals without pictures get nothing.
pub fn show_picture_bytes(ui: &mut Ui, bytes: &[u8]) -> io::Result<()> {
    if !ui.pictures {
        return Ok(());
    }
    let (png, width, height) = match picture::as_png(bytes) {
        Ok(converted) => converted,
        Err(reason) => {
            ui.transcript.push(Item::Notice(reason));
            return Ok(());
        }
    };
    let id = ui.next_picture_id;
    ui.next_picture_id += 1;
    picture::transmit(id, &png)?;
    let (columns, rows) = picture::fit(
        width,
        height,
        (ui.size.0 / 2).min(PICTURE_COLUMNS),
        PICTURE_ROWS,
    );
    ui.transcript
        .push(Item::Picture(PicturePlace { id, columns, rows }));
    Ok(())
}

/// The agent puts the date and a language note before each user message
/// for the model (sessions before the note have the date alone); the window
/// leaves them out.
fn is_date_stamp(text: &str) -> bool {
    let note_ending = format!("{} ", prompt::LANGUAGE_NOTE);
    text.starts_with('[') && (text.ends_with(" UTC] ") || text.ends_with(&note_ending))
}

/// Fills the window with a resumed conversation.
pub fn show_history(ui: &mut Ui, messages: &[Message]) {
    for message in messages {
        let text: String = message
            .parts
            .iter()
            .filter_map(|part| match part {
                Part::Text { text } if !is_date_stamp(text) => Some(text.as_str()),
                Part::Text { .. } | Part::Image { .. } => None,
            })
            .collect();
        match message.role {
            Role::User if !text.is_empty() => ui.transcript.push(Item::User(text)),
            Role::Assistant => {
                if !text.is_empty() {
                    ui.transcript.push(Item::Assistant(text));
                }
                for call in &message.tool_calls {
                    ui.transcript.push(Item::Tool {
                        call: call.clone(),
                        output: None,
                    });
                }
            }
            Role::Tool => {
                let call_id = message.tool_call_id.clone().unwrap_or_default();
                ui.transcript.finish_tool(&call_id, ToolOutput::text(text));
            }
            Role::User | Role::System => {}
        }
    }
}
