//! What a key press means. Bindings follow Claude Code and pi: Enter sends,
//! Esc stops a run, Shift+Tab cycles the permission mode, Ctrl+P the models.
//! The `/shortcuts` window lists them; keep it in step with this file.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Insert(char),
    Newline,
    Backspace,
    Delete,
    Left,
    Right,
    Home,
    End,
    WordLeft,
    WordRight,
    /// Delete the word before the cursor.
    CutWordLeft,
    /// Delete the word after the cursor.
    CutWordRight,
    CutToLineStart,
    CutToLineEnd,
    /// Ctrl+Y: put back the text the last of these four deleted.
    PutBack,
    /// Up and Down: a row in a list, a line in the input, or its history.
    Up,
    Down,
    Submit,
    /// Ctrl+Enter during a run: stop it and send this message now.
    SubmitNow,
    /// Ctrl+V: a picture from the clipboard, or else its text.
    Paste,
    CycleMode,
    /// Esc: stop the run, or clear the input when idle.
    Escape,
    /// Ctrl+C: clear the input, or quit when it is empty.
    Interrupt,
    /// Ctrl+D on an empty input.
    Quit,
    /// Tab: take the highlighted suggestion.
    Complete,
    PageUp,
    PageDown,
    /// Ctrl+Home and Ctrl+End: the top and the bottom of the conversation.
    ScrollTop,
    ScrollBottom,
    /// Ctrl+P: the next of the scoped models.
    CycleModel,
    /// Ctrl+T: show or hide the model's thinking.
    ToggleThinking,
    /// Ctrl+L: draw the whole window again.
    Redraw,
    /// Ctrl+O: every tool call in full, or cut to a preview.
    ToggleTools,
    /// Ctrl+A: the subagents dashboard.
    ShowAgents,
    /// Ctrl+G: the sessions dashboard, on the session that waits for an answer.
    ShowWaitingSession,
    /// Ctrl+S: save the marks in a list such as `/scoped-models`.
    Save,
    Nothing,
}

pub fn action(key: KeyEvent) -> Action {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return control_action(key.code);
    }
    let shift_or_alt = key
        .modifiers
        .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Backspace if alt => Action::CutWordLeft,
        KeyCode::Char('d') if alt => Action::CutWordRight,
        KeyCode::Char('b') if alt => Action::WordLeft,
        KeyCode::Char('f') if alt => Action::WordRight,
        KeyCode::Enter if shift_or_alt => Action::Newline,
        KeyCode::Enter => Action::Submit,
        KeyCode::Char(character) => Action::Insert(character),
        KeyCode::BackTab => Action::CycleMode,
        KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => Action::CycleMode,
        KeyCode::Tab => Action::Complete,
        KeyCode::PageUp => Action::PageUp,
        KeyCode::PageDown => Action::PageDown,
        KeyCode::Backspace => Action::Backspace,
        KeyCode::Delete => Action::Delete,
        KeyCode::Left => Action::Left,
        KeyCode::Right => Action::Right,
        KeyCode::Home => Action::Home,
        KeyCode::End => Action::End,
        KeyCode::Up => Action::Up,
        KeyCode::Down => Action::Down,
        KeyCode::Esc => Action::Escape,
        _ => Action::Nothing,
    }
}

fn control_action(code: KeyCode) -> Action {
    match code {
        KeyCode::Enter => Action::SubmitNow,
        KeyCode::Char('j') => Action::Newline,
        KeyCode::Char('v') => Action::Paste,
        KeyCode::Char('c') => Action::Interrupt,
        KeyCode::Char('d') => Action::Quit,
        KeyCode::Char('a') => Action::ShowAgents,
        KeyCode::Char('g') => Action::ShowWaitingSession,
        KeyCode::Char('e') => Action::End,
        KeyCode::Char('w') => Action::CutWordLeft,
        KeyCode::Char('u') => Action::CutToLineStart,
        KeyCode::Char('k') => Action::CutToLineEnd,
        KeyCode::Char('y') => Action::PutBack,
        KeyCode::Left => Action::WordLeft,
        KeyCode::Right => Action::WordRight,
        KeyCode::Char('p') => Action::CycleModel,
        KeyCode::Char('t') => Action::ToggleThinking,
        KeyCode::Char('l') => Action::Redraw,
        KeyCode::Char('o') => Action::ToggleTools,
        KeyCode::Char('s') => Action::Save,
        KeyCode::Home => Action::ScrollTop,
        KeyCode::End => Action::ScrollBottom,
        _ => Action::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn enter_sends_and_shift_enter_adds_a_line() {
        assert_eq!(
            action(key(KeyCode::Enter, KeyModifiers::NONE)),
            Action::Submit
        );
        assert_eq!(
            action(key(KeyCode::Enter, KeyModifiers::SHIFT)),
            Action::Newline
        );
    }

    #[test]
    fn alt_letters_edit_words_and_plain_ones_are_typed() {
        assert_eq!(
            action(key(KeyCode::Char('d'), KeyModifiers::ALT)),
            Action::CutWordRight
        );
        assert_eq!(
            action(key(KeyCode::Char('d'), KeyModifiers::NONE)),
            Action::Insert('d')
        );
    }

    #[test]
    fn shift_tab_cycles_the_mode() {
        assert_eq!(
            action(key(KeyCode::BackTab, KeyModifiers::SHIFT)),
            Action::CycleMode
        );
    }
}
