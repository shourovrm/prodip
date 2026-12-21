//! The terminal set up for the full window, and put back on the way out,
//! even after an error: the alternate screen, raw mode, bracketed paste,
//! mouse reporting and kitty's key reporting (so Shift+Enter and Ctrl+Enter
//! can be told apart).

use std::io;

use crossterm::cursor::Show;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen, SetTitle};

pub struct FullWindow {
    /// Asked once at the start: asking again on the way out would wait for a
    /// reply that the key reader swallows.
    enhanced_keys: bool,
}

impl FullWindow {
    pub fn enter() -> io::Result<Self> {
        let enhanced_keys = terminal::supports_keyboard_enhancement().unwrap_or(false);
        terminal::enable_raw_mode()?;
        super::theme::detect();
        let mut out = io::stdout();
        execute!(
            out,
            EnterAlternateScreen,
            EnableBracketedPaste,
            EnableMouseCapture
        )?;
        if enhanced_keys {
            execute!(
                out,
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
            )?;
        }
        Ok(Self { enhanced_keys })
    }

    /// The terminal's title, such as the session's title.
    pub fn set_title(title: &str) -> io::Result<()> {
        execute!(io::stdout(), SetTitle(title))
    }
}

impl Drop for FullWindow {
    fn drop(&mut self) {
        let mut out = io::stdout();
        // Restoring the terminal is best effort: there is nowhere left to
        // report a failure, and the shell resets most of it anyway.
        if self.enhanced_keys {
            let _ = execute!(out, PopKeyboardEnhancementFlags);
        }
        let _ = execute!(
            out,
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen,
            Show
        );
        let _ = terminal::disable_raw_mode();
    }
}
