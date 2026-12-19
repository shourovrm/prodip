//! The interactive terminal interface. One loop waits for keys while idle;
//! during a run it also handles the agent's events, a timer for the spinner,
//! and Esc, which stops the run by dropping it.

mod clipboard;
mod editor;
mod keys;
mod picture;
mod screen;
mod slash;
mod transcript;
mod view;

use std::io;
use std::time::{Duration, Instant};

use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event as TerminalEvent, KeyEventKind,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::{execute, terminal};
use prodip_core::agent::{Agent, Approval, Event, Events, Outcome};
use prodip_core::images;
use prodip_core::message::Message;
use prodip_core::permissions;
use prodip_core::plugins::commands::Command;
use tokio::sync::mpsc::{self, UnboundedReceiver};

use keys::Action;
use view::Ui;

pub struct App {
    pub agent: Agent,
    pub events_sender: Events,
    pub events: UnboundedReceiver<Event>,
    pub commands: Vec<Command>,
    pub banner: Vec<String>,
}

/// What the idle loop does after a key.
enum Next {
    Wait,
    Send(Message),
    Quit,
}

/// Runs the interface until the user quits.
///
/// # Errors
/// Fails when the terminal cannot be set up or written to.
pub async fn run(mut app: App) -> io::Result<()> {
    let _terminal = RawTerminal::enter()?;
    let width = terminal::size()?.0;
    let mut ui = Ui::new(
        width,
        app.agent.mode,
        app.agent.model.clone(),
        app.agent.estimated_prompt_tokens(),
    );
    let mut keys = spawn_key_reader();
    ui.print(&app.banner)?;
    while let Some(terminal_event) = keys.recv().await {
        match on_idle_event(&mut app, &mut ui, terminal_event)? {
            Next::Wait => {}
            Next::Quit => break,
            Next::Send(message) => run_turn(&mut app, &mut ui, &mut keys, message).await?,
        }
    }
    ui.screen.finish()
}

fn on_idle_event(app: &mut App, ui: &mut Ui, terminal_event: TerminalEvent) -> io::Result<Next> {
    match terminal_event {
        TerminalEvent::Key(key) if key.kind == KeyEventKind::Press => {
            on_idle_key(app, ui, keys::action(key))
        }
        TerminalEvent::Paste(text) => {
            ui.editor.insert(&text.replace('\r', "\n"));
            ui.redraw().map(|()| Next::Wait)
        }
        TerminalEvent::Resize(width, _) => {
            ui.width = width;
            ui.redraw().map(|()| Next::Wait)
        }
        _ => Ok(Next::Wait),
    }
}

fn on_idle_key(app: &mut App, ui: &mut Ui, action: Action) -> io::Result<Next> {
    match action {
        Action::Submit => return submit(app, ui),
        Action::Quit | Action::Interrupt if ui.editor.is_empty() => return Ok(Next::Quit),
        Action::Interrupt | Action::Escape => ui.editor.clear(),
        Action::PasteImage => paste_image(ui)?,
        Action::CycleMode => ui.mode = permissions::next_mode(ui.mode),
        other => edit(ui, other),
    }
    ui.redraw()?;
    Ok(Next::Wait)
}

/// Keys that only change the input box.
fn edit(ui: &mut Ui, action: Action) {
    let editor = &mut ui.editor;
    match action {
        Action::Insert(character) => editor.insert(character.encode_utf8(&mut [0; 4])),
        Action::Newline => editor.insert("\n"),
        Action::Backspace => editor.backspace(),
        Action::Delete => editor.delete(),
        Action::Left => editor.left(),
        Action::Right => editor.right(),
        Action::Home => editor.home(),
        Action::End => editor.end(),
        Action::HistoryBack => editor.history_back(),
        Action::HistoryForward => editor.history_forward(),
        _ => {}
    }
}

fn submit(app: &mut App, ui: &mut Ui) -> io::Result<Next> {
    if ui.editor.is_empty() {
        return Ok(Next::Wait);
    }
    let (text, pictures) = ui.editor.take();
    if text.starts_with('/') {
        return slash::run(app, ui, &text);
    }
    ui.print(&transcript::user_message(&text))?;
    let mut message = Message::user(text);
    message.parts.extend(pictures);
    Ok(Next::Send(message))
}

fn paste_image(ui: &mut Ui) -> io::Result<()> {
    let picture = clipboard::image()
        .and_then(|png| images::image_part(&png).map_err(|error| error.to_string()));
    match picture {
        Ok(part) => ui.editor.attach_image(part),
        Err(reason) => ui.print(&[transcript::notice(&reason)])?,
    }
    Ok(())
}

/// One run of the agent. The run is a future borrowed from `app.agent`;
/// leaving the loop drops it, which is how Esc stops a run.
async fn run_turn(
    app: &mut App,
    ui: &mut Ui,
    keys: &mut UnboundedReceiver<TerminalEvent>,
    message: Message,
) -> io::Result<()> {
    app.agent.mode = ui.mode;
    ui.working_since = Some(Instant::now());
    let mut ticks = tokio::time::interval(Duration::from_millis(150));
    // The block ends the run's borrow of `app.agent` before finish_turn.
    let result = {
        let run = app.agent.send(message, &app.events_sender);
        tokio::pin!(run);
        loop {
            tokio::select! {
                result = &mut run => break Some(result),
                Some(event) = app.events.recv() => ui.on_event(event)?,
                Some(terminal_event) = keys.recv() => {
                    if on_running_event(ui, &terminal_event)? == Flow::Stop {
                        break None;
                    }
                }
                _ = ticks.tick() => ui.redraw()?,
            }
        }
    };
    finish_turn(app, ui, result)
}

fn finish_turn(
    app: &mut App,
    ui: &mut Ui,
    result: Option<prodip_core::Result<Outcome>>,
) -> io::Result<()> {
    while let Ok(event) = app.events.try_recv() {
        if !matches!(event, Event::PermissionNeeded { .. }) {
            ui.on_event(event)?;
        }
    }
    ui.permission = None;
    ui.working_since = None;
    ui.flush_partial()?;
    let line = match result {
        None => Some(transcript::notice("Stopped.")),
        Some(Ok(Outcome::Answered | Outcome::StepLimit)) => None,
        Some(Ok(Outcome::Denied)) => Some(transcript::notice(
            "Denied. Tell Prodip what to do instead.",
        )),
        Some(Ok(Outcome::Blocked(reason))) => {
            Some(transcript::notice(&format!("Blocked by a hook: {reason}")))
        }
        Some(Err(error)) => Some(transcript::error(&error.to_string())),
    };
    let mut lines: Vec<String> = line.into_iter().collect();
    lines.push(String::new());
    ui.print(&lines)
}

#[derive(PartialEq, Eq)]
enum Flow {
    Continue,
    Stop,
}

/// Keys during a run: answers to a permission question, Esc, Shift+Tab, and typing ahead.
fn on_running_event(ui: &mut Ui, terminal_event: &TerminalEvent) -> io::Result<Flow> {
    let TerminalEvent::Key(key) = *terminal_event else {
        return Ok(Flow::Continue);
    };
    if key.kind != KeyEventKind::Press {
        return Ok(Flow::Continue);
    }
    let action = keys::action(key);
    if ui.permission.is_some()
        && let Action::Insert(answer) = action
    {
        let approval = match answer {
            'y' => Approval::Once,
            'a' => Approval::ForSession,
            _ => Approval::Deny,
        };
        ui.answer_permission(approval)?;
        return Ok(Flow::Continue);
    }
    match action {
        Action::Escape | Action::Interrupt => return Ok(Flow::Stop),
        Action::CycleMode => ui.mode = permissions::next_mode(ui.mode),
        Action::Submit => {}
        other => edit(ui, other),
    }
    ui.redraw()?;
    Ok(Flow::Continue)
}

/// Terminal input is read on its own thread, because crossterm's reader blocks.
fn spawn_key_reader() -> UnboundedReceiver<TerminalEvent> {
    let (sender, receiver) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        while let Ok(terminal_event) = event::read() {
            if sender.send(terminal_event).is_err() {
                break;
            }
        }
    });
    receiver
}

/// Raw mode, bracketed paste and kitty's key reporting (so Shift+Enter is
/// distinguishable), undone when dropped, even on an error.
struct RawTerminal;

impl RawTerminal {
    fn enter() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let mut out = io::stdout();
        execute!(out, EnableBracketedPaste)?;
        if terminal::supports_keyboard_enhancement().unwrap_or(false) {
            execute!(
                out,
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )?;
        }
        Ok(Self)
    }
}

impl Drop for RawTerminal {
    fn drop(&mut self) {
        let mut out = io::stdout();
        // Restoring the terminal is best effort: there is nowhere left to
        // report a failure, and the shell resets most of it anyway.
        if terminal::supports_keyboard_enhancement().unwrap_or(false) {
            let _ = execute!(out, PopKeyboardEnhancementFlags);
        }
        let _ = execute!(out, DisableBracketedPaste);
        let _ = terminal::disable_raw_mode();
    }
}
