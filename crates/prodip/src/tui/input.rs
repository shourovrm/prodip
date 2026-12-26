//! Keys, mouse and paste: what each does while idle, during a run, and
//! while a window is open.

use std::io;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use crossterm::event::{
    Event as TerminalEvent, KeyEventKind, MouseButton, MouseEvent, MouseEventKind,
};
use prodip_core::agent::Approval;
use prodip_core::images;
use prodip_core::message::{Message, Part};
use prodip_core::permissions;

use super::complete;
use super::dashboard::{self, Board, Dashboard};
use super::keys::{self, Action};
use super::question::Progress;
use super::sessions::Peers;
use super::transcript::{Details, Item};
use super::view::{Purpose, Selection, Ui, Window};
use super::{App, Next, agents, clipboard, login, slash, turn};

const WHEEL_LINES: usize = 3;

#[derive(Debug, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Stop,
}

pub fn on_idle_event(
    app: &mut App,
    ui: &mut Ui,
    terminal_event: TerminalEvent,
) -> io::Result<Next> {
    let next = match terminal_event {
        TerminalEvent::Key(key) if key.kind == KeyEventKind::Press => {
            ui.selection = None;
            let next = on_idle_key(app, ui, keys::action(key));
            update_completions(app, ui);
            next
        }
        other => {
            on_screen_event(ui, other);
            Next::Wait
        }
    };
    ui.draw()?;
    Ok(next)
}

/// Mouse, paste and resize, which act the same while idle and during a run.
fn on_screen_event(ui: &mut Ui, terminal_event: TerminalEvent) {
    match terminal_event {
        TerminalEvent::Mouse(mouse) => on_mouse(ui, mouse),
        TerminalEvent::Paste(text) => match &mut ui.window {
            Some(Window::KeyEntry { key, .. }) => key.push_str(text.trim()),
            _ => ui.editor.insert(&text.replace('\r', "\n")),
        },
        TerminalEvent::Resize(width, height) => {
            ui.size = (width, height);
            ui.screen.invalidate();
        }
        _ => {}
    }
}

/// The wheel scrolls; dragging selects, and letting go copies, as in a
/// terminal without mouse reporting.
fn on_mouse(ui: &mut Ui, mouse: MouseEvent) {
    let at = (mouse.row, mouse.column);
    match mouse.kind {
        MouseEventKind::ScrollUp => ui.scroll += WHEEL_LINES,
        MouseEventKind::ScrollDown => ui.scroll = ui.scroll.saturating_sub(WHEEL_LINES),
        MouseEventKind::Down(MouseButton::Left) => {
            ui.selection = Some(Selection { start: at, end: at });
        }
        MouseEventKind::Drag(MouseButton::Left) => {
            if let Some(selection) = &mut ui.selection {
                selection.end = at;
            }
        }
        MouseEventKind::Up(MouseButton::Left) => copy_selection(ui),
        _ => {}
    }
}

fn copy_selection(ui: &mut Ui) {
    let Some(selection) = ui.selection else {
        return;
    };
    if selection.start == selection.end {
        ui.selection = None;
        let address = ui
            .screen
            .last()
            .and_then(|frame| frame.url_at(selection.start));
        match address {
            Some(address) => open_address(ui, &address),
            None => on_click(ui, usize::from(selection.start.0)),
        }
        return;
    }
    let text = ui.selected_text().unwrap_or_default();
    match clipboard::copy(&text) {
        Ok(()) => ui.flash(&format!("Copied {} characters", text.chars().count())),
        Err(reason) => ui.flash(&reason),
    }
}

/// Prodip takes the mouse, so the terminal cannot open links; a click on
/// one opens it here.
fn open_address(ui: &mut Ui, address: &str) {
    match prodip_core::login::open_browser(address) {
        Ok(()) => ui.flash(&format!("Opened {address}")),
        Err(error) => ui.flash(&error.to_string()),
    }
}

/// Keys on a subagent's changes: scroll, merge, discard, or Esc to keep
/// the branch.
fn on_worktree_key(ui: &mut Ui, action: Action) -> Next {
    let Some(Window::Worktree {
        worktree, scroll, ..
    }) = &mut ui.window
    else {
        return Next::Wait;
    };
    let choice = match action {
        Action::Up | Action::PageUp => {
            *scroll = scroll.saturating_sub(1);
            return Next::Wait;
        }
        Action::Down | Action::PageDown => {
            *scroll += 1;
            return Next::Wait;
        }
        Action::Escape | Action::Interrupt => {
            let worktree = worktree.clone();
            ui.window = None;
            agents::keep(ui, &worktree);
            return Next::Wait;
        }
        Action::Insert('m') => agents::Choice::Merge,
        Action::Insert('d') => agents::Choice::Discard,
        _ => return Next::Wait,
    };
    let worktree = worktree.clone();
    ui.window = None;
    Next::Worktree(worktree, choice)
}

fn on_idle_key(app: &mut App, ui: &mut Ui, action: Action) -> Next {
    if on_text_window_key(ui, action) {
        return Next::Wait;
    }
    if matches!(ui.window, Some(Window::Worktree { .. })) {
        return on_worktree_key(ui, action);
    }
    if ui.window.is_some() {
        return on_window_key(app, ui, action);
    }
    if dashboard::on_key(ui, &app.peers, action) {
        return Next::Wait;
    }
    if !ui.completions.is_empty() && on_completion_key(ui, action) {
        return Next::Wait;
    }
    if on_view_key(ui, action) {
        return Next::Wait;
    }
    match action {
        Action::CycleModel => slash::cycle_model(app, ui),
        Action::Submit | Action::SubmitNow => return submit(app, ui),
        Action::Quit | Action::Interrupt if ui.editor.is_empty() => return Next::Quit,
        Action::Interrupt | Action::Escape => ui.editor.clear(),
        other => edit(ui, other),
    }
    Next::Wait
}

/// Keys that act the same while idle and during a run; true when handled.
fn on_view_key(ui: &mut Ui, action: Action) -> bool {
    let page = ui.transcript_rows.saturating_sub(2).max(1);
    match action {
        Action::PageUp => ui.scroll += page,
        Action::PageDown => ui.scroll = ui.scroll.saturating_sub(page),
        Action::ScrollTop => ui.scroll = usize::MAX / 2,
        Action::ScrollBottom => ui.scroll = 0,
        Action::ToggleThinking => ui.transcript.toggle_thinking(),
        Action::Redraw => ui.screen.invalidate(),
        Action::CycleMode => ui.mode = permissions::next_mode(ui.mode),
        Action::Paste => paste(ui),
        Action::ShowDetails => {
            let details = ui.transcript.last_details(usize::from(ui.size.0));
            show_details(ui, details);
        }
        _ => return false,
    }
    true
}

/// A click on a subagent's block opens its work; on a tool call, its output.
fn on_click(ui: &mut Ui, row: usize) {
    if let Some(id) = ui.transcript.subagent_at(row) {
        let selected = ui.subagents.iter().position(|subagent| subagent.id == id);
        ui.dashboard = Some(Dashboard {
            board: Board::Agents,
            selected: selected.unwrap_or(0),
            full: true,
        });
        return;
    }
    let details = ui.transcript.details_at(row, usize::from(ui.size.0));
    show_details(ui, details);
}

/// Opens a tool call's whole output in a window above the input.
fn show_details(ui: &mut Ui, details: Option<Details>) {
    if let Some(Details { title, lines }) = details {
        ui.window = Some(Window::Text {
            title,
            lines,
            scroll: 0,
        });
    }
}

/// Up and Down move in the suggestions, Tab takes one, and Enter takes
/// one and, for a command, runs it. True when the key was used.
fn on_completion_key(ui: &mut Ui, action: Action) -> bool {
    let last = ui.completions.len() - 1;
    match action {
        Action::Up => ui.completion_cursor = ui.completion_cursor.saturating_sub(1),
        Action::Down => ui.completion_cursor = (ui.completion_cursor + 1).min(last),
        Action::Escape => ui.completions.clear(),
        Action::Complete => take_completion(ui),
        Action::Submit if !ui.editor.text().starts_with('/') => take_completion(ui),
        Action::Submit => {
            take_completion(ui);
            return false;
        }
        _ => return false,
    }
    true
}

fn take_completion(ui: &mut Ui) {
    if let Some(chosen) = ui.completions.get(ui.completion_cursor) {
        let text = complete::apply(ui.editor.text(), chosen);
        ui.editor.set_text(text.trim_end());
        if !text.ends_with('/') && !text.starts_with('/') {
            ui.editor.insert(" ");
        }
    }
    ui.completions.clear();
}

/// Suggestions for the word being typed: commands after `/`, files after `@`.
fn update_completions(app: &App, ui: &mut Ui) {
    let text = ui.editor.text();
    let wants_files = text
        .rsplit(char::is_whitespace)
        .next()
        .is_some_and(|word| word.starts_with('@'));
    if wants_files && ui.files.is_none() {
        ui.files = Some(complete::project_files(&app.agent.context.project_dir));
    }
    let files = ui.files.as_deref().unwrap_or_default();
    let found = complete::suggestions(text, &slash::commands(app), files);
    if found != ui.completions {
        ui.completion_cursor = 0;
    }
    ui.completions = found;
}

/// A text window only shows: arrows and page keys scroll it, and any other
/// key closes it and goes on to the input, so typing is never stuck. True
/// when the key was used up.
fn on_text_window_key(ui: &mut Ui, action: Action) -> bool {
    let Some(Window::Text { scroll, .. }) = &mut ui.window else {
        return false;
    };
    match action {
        Action::Up | Action::PageUp => *scroll = scroll.saturating_sub(1),
        Action::Down | Action::PageDown => *scroll += 1,
        Action::Escape | Action::Interrupt => ui.window = None,
        _ => {
            ui.window = None;
            return false;
        }
    }
    true
}

fn on_window_key(app: &mut App, ui: &mut Ui, action: Action) -> Next {
    let Some(window) = &mut ui.window else {
        return Next::Wait;
    };
    if matches!(action, Action::Escape | Action::Interrupt) {
        if let Window::Question(dialog) = window {
            dialog.dismiss();
        }
        ui.window = None;
        return Next::Wait;
    }
    if matches!(window, Window::KeyEntry { .. }) {
        return on_key_entry_key(app, ui, action);
    }
    match window {
        Window::Picker(picker, _) => match action {
            Action::Up => picker.up(),
            Action::Down => picker.down(),
            Action::Insert(' ') | Action::Submit if picker.is_multi() => picker.toggle(),
            Action::Save => slash::save_marks(app, ui),
            Action::Insert(character) => picker.type_char(character),
            Action::Backspace => picker.backspace(),
            Action::Submit => return slash::picked(app, ui),
            _ => {}
        },
        Window::Settings(panel) => match action {
            Action::Up => panel.up(),
            Action::Down => panel.down(),
            Action::Submit | Action::Insert(' ') => return change_setting(app, ui),
            _ => {}
        },
        Window::Question(_) => on_question_key(ui, action),
        Window::Text { .. } | Window::KeyEntry { .. } | Window::Worktree { .. } => {}
    }
    Next::Wait
}

/// Typing, Backspace and Ctrl+V edit the key; Enter saves it.
fn on_key_entry_key(app: &mut App, ui: &mut Ui, action: Action) -> Next {
    if action == Action::Submit {
        return login::save_key(app, ui);
    }
    let pasted = if action == Action::Paste {
        match clipboard::text() {
            Ok(text) => Some(text),
            Err(reason) => {
                ui.flash(&reason);
                return Next::Wait;
            }
        }
    } else {
        None
    };
    let Some(Window::KeyEntry { key, .. }) = &mut ui.window else {
        return Next::Wait;
    };
    match action {
        Action::Insert(character) => key.push(character),
        Action::Backspace => {
            key.pop();
        }
        Action::Paste => key.push_str(pasted.unwrap_or_default().trim()),
        _ => {}
    }
    Next::Wait
}

/// A change in `/config` applies to this session at once and is saved for
/// the next. The background model is chosen from the model list instead.
fn change_setting(app: &mut App, ui: &mut Ui) -> Next {
    let Some(Window::Settings(panel)) = &mut ui.window else {
        return Next::Wait;
    };
    if panel.picks_background_model() {
        return Next::OpenModels(Purpose::BackgroundModel);
    }
    if let Err(error) = panel.change(&mut ui.config) {
        ui.transcript.push(Item::Error(error.to_string()));
    }
    app.agent.config = Arc::new(ui.config.clone());
    app.agent.context.sandbox = ui.config.sandbox.clone();
    Next::Wait
}

fn on_question_key(ui: &mut Ui, action: Action) {
    let Some(Window::Question(dialog)) = &mut ui.window else {
        return;
    };
    match action {
        Action::Up => dialog.up(),
        Action::Down => dialog.down(),
        Action::Insert(character) => dialog.type_char(character),
        Action::Backspace => dialog.backspace(),
        Action::Submit if dialog.enter() == Progress::Done => ui.window = None,
        _ => {}
    }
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
        Action::WordLeft => editor.word_left(),
        Action::WordRight => editor.word_right(),
        Action::CutWordLeft => editor.cut_word_left(),
        Action::CutWordRight => editor.cut_word_right(),
        Action::CutToLineStart => editor.cut_to_line_start(),
        Action::CutToLineEnd => editor.cut_to_line_end(),
        Action::PutBack => editor.put_back(),
        Action::Up => editor.up(),
        Action::Down => editor.down(),
        _ => {}
    }
}

fn submit(app: &mut App, ui: &mut Ui) -> Next {
    if ui.editor.is_empty() {
        return Next::Wait;
    }
    let (text, pictures) = ui.editor.take();
    submit_text(app, ui, text, pictures)
}

/// Sends what was typed during the last run, joined into one message, as
/// Claude Code does with queued messages. A `!` command goes alone, so the
/// messages around it never reach the shell.
pub fn send_queued(app: &mut App, ui: &mut Ui) -> Next {
    let is_command = |(text, _): &(String, Vec<Part>)| text.starts_with('!');
    let count = match ui.queued.first() {
        None => return Next::Wait,
        Some(first) if is_command(first) => 1,
        Some(_) => ui
            .queued
            .iter()
            .position(is_command)
            .unwrap_or(ui.queued.len()),
    };
    let mut texts = Vec::new();
    let mut pictures = Vec::new();
    for (text, attached) in ui.queued.drain(..count) {
        texts.push(text);
        pictures.extend(attached);
    }
    submit_text(app, ui, texts.join("\n\n"), pictures)
}

/// A command, a note to remember (`#`), a shell command (`!`), or a message
/// for the model.
fn submit_text(app: &mut App, ui: &mut Ui, text: String, pictures: Vec<Part>) -> Next {
    ui.scroll = 0;
    if text.starts_with('/') {
        return slash::run(app, ui, &text);
    }
    if let Some(note) = text.strip_prefix('#') {
        slash::remember(app, ui, note.trim());
        return Next::Wait;
    }
    if let Some(command) = text.strip_prefix('!') {
        if command.trim().is_empty() {
            return Next::Wait;
        }
        return Next::Shell(command.trim().to_string());
    }
    ui.transcript.push(Item::User(text.clone()));
    show_attached_pictures(ui, &pictures);
    let mut message = Message::user(text);
    message.parts.extend(pictures);
    Next::Send(message)
}

/// Draws the pictures attached to the user's message under it.
fn show_attached_pictures(ui: &mut Ui, pictures: &[Part]) {
    for part in pictures {
        let Part::Image { data, .. } = part else {
            continue;
        };
        let shown = STANDARD
            .decode(data)
            .map_err(|error| error.to_string())
            .and_then(|bytes| {
                turn::show_picture_bytes(ui, &bytes).map_err(|error| error.to_string())
            });
        if let Err(reason) = shown {
            ui.transcript
                .push(Item::Error(format!("could not show the picture: {reason}")));
        }
    }
}

/// Ctrl+V: the clipboard's picture, or else its text.
fn paste(ui: &mut Ui) {
    let picture = clipboard::image()
        .and_then(|png| images::image_part(&png).map_err(|error| error.to_string()));
    if let Ok(part) = picture {
        ui.editor.attach_image(part);
        return;
    }
    match clipboard::text() {
        Ok(text) => ui.editor.insert(&text.replace('\r', "\n")),
        Err(reason) => ui.flash(&reason),
    }
}

/// Events during a run: answers to a permission question or the model's
/// questions, Esc, and typing ahead.
pub fn on_running_event(
    ui: &mut Ui,
    peers: &Peers,
    terminal_event: TerminalEvent,
) -> io::Result<Flow> {
    let TerminalEvent::Key(key) = terminal_event else {
        on_screen_event(ui, terminal_event);
        return ui.draw().map(|()| Flow::Continue);
    };
    if key.kind != KeyEventKind::Press {
        return Ok(Flow::Continue);
    }
    let flow = on_running_key(ui, peers, keys::action(key));
    ui.draw()?;
    Ok(flow)
}

fn on_running_key(ui: &mut Ui, peers: &Peers, action: Action) -> Flow {
    if matches!(ui.window, Some(Window::Question(_))) {
        if matches!(action, Action::Escape | Action::Interrupt) {
            if let Some(Window::Question(dialog)) = &mut ui.window {
                dialog.dismiss();
            }
            ui.window = None;
            return Flow::Continue;
        }
        on_question_key(ui, action);
        return Flow::Continue;
    }
    if ui.permission.is_some()
        && let Action::Insert(answer) = action
    {
        answer_permission(ui, answer);
        return Flow::Continue;
    }
    if dashboard::on_key(ui, peers, action) {
        return Flow::Continue;
    }
    if on_view_key(ui, action) {
        return Flow::Continue;
    }
    match action {
        Action::Escape | Action::Interrupt => return Flow::Stop,
        Action::Submit => queue_input(ui),
        Action::SubmitNow => {
            queue_input(ui);
            return Flow::Stop;
        }
        other => edit(ui, other),
    }
    Flow::Continue
}

/// 1 or y: yes. 2 or a: yes, and don't ask again. Anything else: no.
fn answer_permission(ui: &mut Ui, answer: char) {
    let Some(pending) = ui.permission.take() else {
        return;
    };
    let approval = match (answer, pending.suggestion) {
        ('1' | 'y', _) => Approval::Once,
        ('2' | 'a', Some(suggestion)) => Approval::Always(suggestion),
        _ => Approval::Deny,
    };
    // The run may have ended meanwhile; then nobody waits for the answer.
    let _ = pending.reply.send(approval);
}

fn queue_input(ui: &mut Ui) {
    if !ui.editor.is_empty() {
        ui.queued.push(ui.editor.take());
    }
}
