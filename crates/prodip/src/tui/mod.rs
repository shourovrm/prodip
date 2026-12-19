//! The interactive terminal interface. One loop waits for keys while idle;
//! during a run it also handles the agent's events, a timer for the spinner,
//! and Esc, which stops the run by dropping it.

mod clipboard;
mod editor;
mod keys;
mod picture;
mod screen;
mod settings;
mod slash;
mod transcript;
mod view;

use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event as TerminalEvent, KeyEventKind,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::{execute, terminal};
use prodip_core::account::{self, Account};
use prodip_core::agent::{Agent, Approval, Event, Events, Outcome};
use prodip_core::message::{Message, Part};
use prodip_core::permissions;
use prodip_core::plugins::commands::Command;
use prodip_core::{compact, images};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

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
    /// `/compact`, with what the summary should keep.
    Compact(String),
    Quit,
}

/// Figures for the status line, read in the background so they never
/// delay a key.
struct Background {
    account: prodip_core::Result<Account>,
    context_window: Option<u64>,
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
        &app.agent.config,
        app.agent.model.clone(),
        app.agent.estimated_prompt_tokens(),
    );
    let mut keys = spawn_key_reader();
    let (background_sender, mut background) = mpsc::unbounded_channel();
    refresh_in_background(&app.agent, &background_sender);
    ui.print(&app.banner)?;
    loop {
        let next = tokio::select! {
            Some(terminal_event) = keys.recv() => on_idle_event(&mut app, &mut ui, terminal_event)?,
            Some(update) = background.recv() => {
                show_background(&mut app, &mut ui, update)?;
                Next::Wait
            }
            else => break,
        };
        let runs_the_agent = matches!(next, Next::Send(_) | Next::Compact(_));
        if act(&mut app, &mut ui, &mut keys, next).await? == Flow::Stop {
            break;
        }
        if runs_the_agent {
            refresh_in_background(&app.agent, &background_sender);
        }
    }
    ui.screen.finish()
}

/// Runs what a key asked for, then whatever was queued during it.
async fn act(
    app: &mut App,
    ui: &mut Ui,
    keys: &mut UnboundedReceiver<TerminalEvent>,
    mut next: Next,
) -> io::Result<Flow> {
    loop {
        let job = match next {
            Next::Wait => return Ok(Flow::Continue),
            Next::Quit => return Ok(Flow::Stop),
            Next::Send(message) => Job::Send(message),
            Next::Compact(focus) => Job::Compact(focus),
        };
        run_turn(app, ui, keys, job).await?;
        next = send_queued(app, ui)?;
    }
}

fn refresh_in_background(agent: &Agent, sender: &UnboundedSender<Background>) {
    let client = agent.client.clone();
    let model = agent.model.clone();
    let known_window = agent.context_window.or(agent.config.compact.context_window);
    let sender = sender.clone();
    tokio::spawn(async move {
        let account = account::fetch(&client).await;
        let context_window = match known_window {
            Some(window) => Some(window),
            None => compact::context_window(&client, &model).await.ok(),
        };
        // The interface may have closed meanwhile; then nobody needs this.
        let _ = sender.send(Background {
            account,
            context_window,
        });
    });
}

fn show_background(app: &mut App, ui: &mut Ui, update: Background) -> io::Result<()> {
    if app.agent.context_window.is_none() {
        app.agent.context_window = update.context_window;
    }
    ui.context_window = update.context_window;
    match update.account {
        Ok(account) => ui.account = Some(account),
        Err(error) if ui.account.is_none() => {
            ui.print(&[transcript::notice(&format!(
                "No balance for the status line: {error}"
            ))])?;
        }
        Err(_) => {}
    }
    ui.redraw()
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
    if ui.settings.is_some() {
        on_settings_key(app, ui, action)?;
        return Ok(Next::Wait);
    }
    match action {
        Action::Submit | Action::SubmitNow => return submit(app, ui),
        Action::Quit | Action::Interrupt if ui.editor.is_empty() => return Ok(Next::Quit),
        Action::Interrupt | Action::Escape => ui.editor.clear(),
        Action::Paste => paste(ui)?,
        Action::CycleMode => ui.mode = permissions::next_mode(ui.mode),
        other => edit(ui, other),
    }
    ui.redraw()?;
    Ok(Next::Wait)
}

/// Keys while the `/config` panel is open. A change applies to this
/// session at once and is saved for the next.
fn on_settings_key(app: &mut App, ui: &mut Ui, action: Action) -> io::Result<()> {
    let Some(panel) = &mut ui.settings else {
        return Ok(());
    };
    match action {
        Action::HistoryBack => panel.up(),
        Action::HistoryForward => panel.down(),
        Action::Submit | Action::Insert(' ') => {
            if let Err(error) = panel.change(&mut ui.config) {
                ui.print(&[transcript::error(&error.to_string())])?;
            }
            app.agent.config = Arc::new(ui.config.clone());
            app.agent.context.sandbox = ui.config.sandbox.clone();
        }
        Action::Escape | Action::Interrupt | Action::Quit => ui.settings = None,
        _ => {}
    }
    ui.redraw()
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
    submit_text(app, ui, text, pictures)
}

/// Sends what was typed during the last run, joined into one message, as
/// Claude Code does with queued messages.
fn send_queued(app: &mut App, ui: &mut Ui) -> io::Result<Next> {
    if ui.queued.is_empty() {
        return Ok(Next::Wait);
    }
    let mut texts = Vec::new();
    let mut pictures = Vec::new();
    for (text, attached) in ui.queued.drain(..) {
        texts.push(text);
        pictures.extend(attached);
    }
    submit_text(app, ui, texts.join("\n\n"), pictures)
}

fn submit_text(app: &mut App, ui: &mut Ui, text: String, pictures: Vec<Part>) -> io::Result<Next> {
    if text.starts_with('/') {
        return slash::run(app, ui, &text);
    }
    ui.print(&transcript::user_message(&text))?;
    let mut message = Message::user(text);
    message.parts.extend(pictures);
    Ok(Next::Send(message))
}

/// Ctrl+V: the clipboard's picture, or else its text.
fn paste(ui: &mut Ui) -> io::Result<()> {
    let picture = clipboard::image()
        .and_then(|png| images::image_part(&png).map_err(|error| error.to_string()));
    if let Ok(part) = picture {
        ui.editor.attach_image(part);
        return Ok(());
    }
    match clipboard::text() {
        Ok(text) => ui.editor.insert(&text.replace('\r', "\n")),
        Err(reason) => ui.print(&[transcript::notice(&reason)])?,
    }
    Ok(())
}

/// What a run does: answer a message, or compact the conversation.
enum Job {
    Send(Message),
    Compact(String),
}

/// One run of the agent. The run is a future borrowed from `app.agent`;
/// leaving the loop drops it, which is how Esc stops a run.
async fn run_turn(
    app: &mut App,
    ui: &mut Ui,
    keys: &mut UnboundedReceiver<TerminalEvent>,
    job: Job,
) -> io::Result<()> {
    app.agent.mode = ui.mode;
    ui.working_since = Some(Instant::now());
    let mut ticks = tokio::time::interval(Duration::from_millis(150));
    // The block ends the run's borrow of `app.agent` before finish_turn.
    let result = {
        let agent = &mut app.agent;
        let events = &app.events_sender;
        let run = async move {
            match job {
                Job::Send(message) => agent.send(message, events).await,
                Job::Compact(focus) => agent
                    .compact(Some(&focus), events)
                    .await
                    .map(|()| Outcome::Answered),
            }
        };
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
        answer_permission(ui, answer)?;
        return Ok(Flow::Continue);
    }
    match action {
        Action::Escape | Action::Interrupt => return Ok(Flow::Stop),
        Action::CycleMode => ui.mode = permissions::next_mode(ui.mode),
        Action::Submit => queue_input(ui),
        Action::SubmitNow => {
            queue_input(ui);
            return Ok(Flow::Stop);
        }
        Action::Paste => paste(ui)?,
        other => edit(ui, other),
    }
    ui.redraw()?;
    Ok(Flow::Continue)
}

/// 1 or y: yes. 2 or a: yes, and don't ask again. Anything else: no.
fn answer_permission(ui: &mut Ui, answer: char) -> io::Result<()> {
    let suggestion = ui
        .permission
        .as_ref()
        .and_then(|pending| pending.suggestion.clone());
    let approval = match (answer, suggestion) {
        ('1' | 'y', _) => Approval::Once,
        ('2' | 'a', Some(suggestion)) => Approval::Always(suggestion),
        _ => Approval::Deny,
    };
    ui.answer_permission(approval)
}

fn queue_input(ui: &mut Ui) {
    if !ui.editor.is_empty() {
        ui.queued.push(ui.editor.take());
    }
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
