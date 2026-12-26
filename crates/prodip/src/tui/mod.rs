//! The interactive interface, a full window as in Claude Code and pi. One
//! loop waits for keys while idle; during a run it also handles the agent's
//! events and a timer for the spinner. Esc stops a run by dropping it.

mod agents;
mod clipboard;
mod complete;
mod dashboard;
mod diff;
mod editor;
mod frame;
mod input;
mod keys;
mod login;
mod picker;
mod picture;
mod question;
mod reports;
mod rewind;
mod sessions;
mod settings;
mod slash;
mod status_bar;
mod terminal;
pub mod text;
mod theme;
mod transcript;
mod turn;
mod view;

use std::io;

use crossterm::event::{self, Event as TerminalEvent};
use prodip_core::account::{self, Account};
use prodip_core::agent::{Agent, Event, Events};
use prodip_core::compact;
use prodip_core::message::Message;
use prodip_core::plugins::commands::Command;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

pub use sessions::Peers;
use text::Line;
use transcript::Item;
use view::Ui;

/// How long the terminal stays without input before its background is asked again.
const THEME_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

pub struct App {
    pub agent: Agent,
    pub events_sender: Events,
    pub events: UnboundedReceiver<Event>,
    pub commands: Vec<Command>,
    pub banner: Vec<Line>,
    pub peers: sessions::Peers,
    pub peer_events: UnboundedReceiver<sessions::PeerEvent>,
    /// The scoped-model entry whose providers `/providers` shows.
    pub providers_entry: String,
}

/// What the idle loop does after a key.
pub enum Next {
    Wait,
    Send(Message),
    /// `!`: a command for the user's own shell.
    Shell(String),
    /// `/compact`, with what the summary should keep.
    Compact(String),
    /// A model list, which may have to be fetched first.
    OpenModels(view::Purpose),
    /// The providers of a scoped-model entry, fetched first.
    OpenProviders(String),
    /// A browser sign-in, waited for until it ends or Esc cancels it.
    SignIn(&'static prodip_core::providers::Provider),
    /// `/undo` or `/rewind`.
    Rewind(rewind::Job),
    /// Merge or discard what a subagent changed in its worktree.
    Worktree(prodip_core::worktree::Worktree, agents::Choice),
    Quit,
}

/// Figures for the footer, read in the background so they never delay a key.
struct Background {
    /// None for providers other than `OpenRouter`, which report no balance.
    account: Option<prodip_core::Result<Account>>,
    context_window: Option<u64>,
}

/// Runs the interface until the user quits.
///
/// # Errors
/// Fails when the terminal cannot be set up or written to.
pub async fn run(mut app: App) -> io::Result<()> {
    let _window = terminal::FullWindow::enter()?;
    let mut ui = new_ui(&app, crossterm::terminal::size()?);
    app.peers.publish(&ui);
    let mut terminal_events = spawn_terminal_reader();
    let (background_sender, mut background) = mpsc::unbounded_channel();
    refresh_in_background(&app.agent, &background_sender);
    ui.draw()?;
    loop {
        let model_before = app.agent.model.clone();
        let provider_before = app.agent.config.provider.clone();
        let next = tokio::select! {
            Some(terminal_event) = terminal_events.recv() => input::on_idle_event(&mut app, &mut ui, terminal_event)?,
            Some(update) = background.recv() => {
                show_background(&mut app, &mut ui, update);
                ui.draw()?;
                Next::Wait
            }
            Some(peer_event) = app.peer_events.recv() => on_idle_peer_event(&app.peers, &mut ui, peer_event)?,
            else => break,
        };
        app.peers.publish(&ui);
        let runs_the_agent = matches!(next, Next::Send(_) | Next::Compact(_));
        if !act(&mut app, &mut ui, &mut terminal_events, next).await? {
            break;
        }
        // A new model has its own context window, which the footer shows.
        if runs_the_agent
            || app.agent.model != model_before
            || app.agent.config.provider != provider_before
        {
            refresh_in_background(&app.agent, &background_sender);
            ui.branch = status_bar::git_branch(&ui.project_dir);
        }
    }
    Ok(())
}

/// The window with the banner and any resumed conversation.
fn new_ui(app: &App, size: (u16, u16)) -> Ui {
    let project_dir = app.agent.context.project_dir.clone();
    let mut ui = Ui::new(
        size,
        &app.agent.config,
        app.agent.model.clone(),
        project_dir,
    );
    ui.prompt_tokens = app.agent.estimated_prompt_tokens();
    ui.branch = status_bar::git_branch(&ui.project_dir);
    ui.transcript.push(Item::Lines(app.banner.clone()));
    turn::show_history(&mut ui, &app.agent.messages);
    ui
}

/// Another session's request or the listing while idle; a message from
/// another session starts a turn, so the agent reads it.
fn on_idle_peer_event(peers: &Peers, ui: &mut Ui, event: sessions::PeerEvent) -> io::Result<Next> {
    let reaction = sessions::on_event(peers, ui, event);
    ui.draw()?;
    Ok(match reaction {
        sessions::Reaction::Answer(text) => Next::Send(Message::user(text)),
        sessions::Reaction::Nothing | sessions::Reaction::Stop => Next::Wait,
    })
}

/// Runs what a key asked for, then whatever was queued during it. False
/// when the user quits.
async fn act(
    app: &mut App,
    ui: &mut Ui,
    terminal_events: &mut UnboundedReceiver<TerminalEvent>,
    mut next: Next,
) -> io::Result<bool> {
    loop {
        let job = match next {
            Next::Wait => return Ok(true),
            Next::Quit => return Ok(false),
            Next::OpenModels(purpose) => {
                slash::open_model_list(app, ui, purpose).await;
                ui.draw()?;
                return Ok(true);
            }
            Next::OpenProviders(entry) => {
                slash::open_provider_choice(app, ui, &entry).await;
                ui.draw()?;
                return Ok(true);
            }
            Next::SignIn(provider) => {
                next = login::browser_sign_in(app, ui, terminal_events, provider).await?;
                ui.draw()?;
                continue;
            }
            Next::Rewind(job) => {
                rewind::run(app, ui, job).await;
                ui.draw()?;
                return Ok(true);
            }
            Next::Worktree(worktree, choice) => {
                agents::decide(ui, worktree, choice).await;
                ui.draw()?;
                return Ok(true);
            }
            Next::Send(message) => turn::Job::Send(message),
            Next::Shell(command) => turn::Job::Shell(command),
            Next::Compact(focus) => turn::Job::Compact(focus),
        };
        turn::run(app, ui, terminal_events, job).await?;
        agents::review_next(ui).await;
        ui.draw()?;
        next = input::send_queued(app, ui);
    }
}

fn refresh_in_background(agent: &Agent, sender: &UnboundedSender<Background>) {
    let client = agent.client.clone();
    let model = agent.model.clone();
    let known_window = agent.context_window.or(agent.config.compact.context_window);
    let sender = sender.clone();
    tokio::spawn(async move {
        let account = if client.is_openrouter() {
            Some(account::fetch(&client).await)
        } else if client.provider().id == prodip_core::providers::ANONROUTER {
            anonrouter_account().await
        } else {
            None
        };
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

/// `AnonRouter`'s balance, when its management key is set.
async fn anonrouter_account() -> Option<prodip_core::Result<Account>> {
    let balance = prodip_core::anonrouter::balance().await.transpose()?;
    Some(balance.map(|balance| Account {
        balance,
        today: None,
        month: None,
        key_limit_left: None,
    }))
}

fn show_background(app: &mut App, ui: &mut Ui, update: Background) {
    if app.agent.context_window.is_none() {
        app.agent.context_window = update.context_window;
    }
    ui.context_window = update.context_window;
    match update.account {
        None => ui.account = None,
        Some(Ok(account)) => ui.account = Some(account),
        Some(Err(error)) if ui.account.is_none() => {
            ui.transcript
                .push(Item::Notice(format!("No balance for the footer: {error}")));
        }
        Some(Err(_)) => {}
    }
}

/// Terminal input is read on its own thread, because crossterm's reader
/// blocks. While no key comes for a while, the thread asks the terminal for
/// its background again; crossterm is not reading then, so it cannot
/// swallow the reply.
fn spawn_terminal_reader() -> UnboundedReceiver<TerminalEvent> {
    let (sender, receiver) = mpsc::unbounded_channel();
    std::thread::spawn(move || {
        while let Ok(has_input) = event::poll(THEME_CHECK_INTERVAL) {
            let terminal_event = if has_input {
                event::read()
            } else if theme::recheck() {
                // A resize to the same size redraws the window in the new tints.
                crossterm::terminal::size()
                    .map(|(width, height)| TerminalEvent::Resize(width, height))
            } else {
                continue;
            };
            let Ok(terminal_event) = terminal_event else {
                break;
            };
            if sender.send(terminal_event).is_err() {
                break;
            }
        }
    });
    receiver
}
