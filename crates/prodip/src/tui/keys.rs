//! What a key press means. Bindings follow Claude Code: Enter sends, Esc
//! stops a run, Shift+Tab cycles the permission mode.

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
    HistoryBack,
    HistoryForward,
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
    Nothing,
}

pub fn action(key: KeyEvent) -> Action {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return control_action(key.code);
    }
    let shift_or_alt = key
        .modifiers
        .intersects(KeyModifiers::SHIFT | KeyModifiers::ALT);
    match key.code {
        KeyCode::Enter if shift_or_alt => Action::Newline,
        KeyCode::Enter => Action::Submit,
        KeyCode::Char(character) => Action::Insert(character),
        KeyCode::BackTab => Action::CycleMode,
        KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => Action::CycleMode,
        KeyCode::Backspace => Action::Backspace,
        KeyCode::Delete => Action::Delete,
        KeyCode::Left => Action::Left,
        KeyCode::Right => Action::Right,
        KeyCode::Home => Action::Home,
        KeyCode::End => Action::End,
        KeyCode::Up => Action::HistoryBack,
        KeyCode::Down => Action::HistoryForward,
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
        KeyCode::Char('a') => Action::Home,
        KeyCode::Char('e') => Action::End,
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
    fn shift_tab_cycles_the_mode() {
        assert_eq!(
            action(key(KeyCode::BackTab, KeyModifiers::SHIFT)),
            Action::CycleMode
        );
    }
}
