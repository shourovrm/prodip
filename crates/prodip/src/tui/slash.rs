//! Commands typed with a leading `/`. Built-in ones manage the session;
//! any other name is looked up among the user's and plugins' commands, whose
//! text is sent to the model as a message.

use std::io;

use prodip_core::message::Message;
use prodip_core::permissions;
use prodip_core::session::{self, Session};

use super::settings::Panel;
use super::view::{Ui, mode_name};
use super::{App, Next, transcript};
use crate::setup;

const HELP: &str = "/model [id]       show or change the model
/mode             cycle the permission mode (also Shift+Tab)
/compact [focus]  replace the conversation with a summary; focus says what to keep
/config           settings: auto-compact, status line, sandbox network
/new              start a new session
/resume [n]       list this folder's sessions, or open number n
/search text      find text in all sessions
/quit, /q         leave (also Ctrl+D)
Keys: Enter sends (queues during a run) · Ctrl+Enter sends now, stopping the run ·
Shift+Enter new line · Esc stops a run · Ctrl+V pastes a picture or text";

pub fn run(app: &mut App, ui: &mut Ui, line: &str) -> io::Result<Next> {
    let (name, arguments) = line[1..].split_once(' ').unwrap_or((&line[1..], ""));
    let arguments = arguments.trim();
    let lines = match name {
        "help" => help_lines(app),
        "quit" | "exit" | "q" => return Ok(Next::Quit),
        "compact" => return Ok(Next::Compact(arguments.to_string())),
        "config" => {
            ui.settings = Some(Panel::default());
            ui.redraw()?;
            return Ok(Next::Wait);
        }
        "model" => change_model(app, ui, arguments),
        "mode" => {
            ui.mode = permissions::next_mode(ui.mode);
            vec![format!("mode: {}", mode_name(ui.mode))]
        }
        "new" => start_new_session(app),
        "resume" => resume(app, arguments),
        "search" => search(arguments),
        _ => return custom_command(app, ui, name, arguments),
    };
    let lines: Vec<String> = lines.iter().map(|line| transcript::dim(line)).collect();
    ui.print(&lines)?;
    Ok(Next::Wait)
}

fn help_lines(app: &App) -> Vec<String> {
    let mut lines: Vec<String> = HELP.lines().map(str::to_string).collect();
    for command in &app.commands {
        lines.push(format!("/{}  {}", command.name, command.description));
    }
    lines
}

fn change_model(app: &mut App, ui: &mut Ui, model: &str) -> Vec<String> {
    if model.is_empty() {
        return vec![format!("model: {}", app.agent.model)];
    }
    app.agent.model = model.to_string();
    app.agent.context_window = None;
    ui.model = model.to_string();
    ui.context_window = None;
    vec![format!("model: {model}")]
}

fn start_new_session(app: &mut App) -> Vec<String> {
    let created = setup::sessions_dir()
        .and_then(|dir| Session::create(&dir, &app.agent.context.project_dir, &app.agent.model));
    match created {
        Ok(session) => {
            app.agent.context.session_dir = session.files_dir();
            app.agent.session = Some(session);
            app.agent.messages.clear();
            vec!["new session".to_string()]
        }
        Err(error) => vec![format!("could not start a session: {error}")],
    }
}

fn resume(app: &mut App, number: &str) -> Vec<String> {
    let project = app.agent.context.project_dir.clone();
    let summaries = match setup::sessions_dir().and_then(|dir| session::list(&dir)) {
        Ok(summaries) => summaries
            .into_iter()
            .filter(|summary| summary.project == project)
            .collect::<Vec<_>>(),
        Err(error) => return vec![format!("could not list sessions: {error}")],
    };
    let Ok(index) = number.parse::<usize>() else {
        return summaries
            .iter()
            .enumerate()
            .map(|(index, summary)| format!("{:>3}  {}", index + 1, summary.title))
            .collect();
    };
    let Some(summary) = index.checked_sub(1).and_then(|index| summaries.get(index)) else {
        return vec![format!("there is no session {index}")];
    };
    match Session::open(&summary.path) {
        Ok((session, entries)) => {
            app.agent.messages = session::messages_on_branch(&entries);
            app.agent.context.session_dir = session.files_dir();
            app.agent.session = Some(session);
            vec![format!(
                "resumed: {} ({} messages)",
                summary.title,
                app.agent.messages.len()
            )]
        }
        Err(error) => vec![format!("could not open the session: {error}")],
    }
}

fn search(query: &str) -> Vec<String> {
    if query.is_empty() {
        return vec!["usage: /search text".to_string()];
    }
    match setup::sessions_dir().and_then(|dir| session::search(&dir, query)) {
        Ok(hits) if hits.is_empty() => vec!["no matches".to_string()],
        Ok(hits) => hits
            .iter()
            .take(20)
            .map(|hit| format!("{}: {}", hit.path.display(), hit.text))
            .collect(),
        Err(error) => vec![format!("search failed: {error}")],
    }
}

fn custom_command(app: &App, ui: &mut Ui, name: &str, arguments: &str) -> io::Result<Next> {
    let Some(command) = app.commands.iter().find(|command| command.name == name) else {
        ui.print(&[transcript::notice(&format!(
            "unknown command /{name}; /help lists them"
        ))])?;
        return Ok(Next::Wait);
    };
    let text = command.expand(arguments);
    ui.print(&transcript::user_message(&format!("/{name} {arguments}")))?;
    Ok(Next::Send(Message::user(text)))
}
