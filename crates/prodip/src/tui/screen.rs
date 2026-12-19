//! Inline drawing in the terminal's normal screen, as pi and Claude Code do.
//! Finished output is printed once and scrolls into the terminal's own
//! scrollback, where search and selection keep working. Only the "live block"
//! at the bottom (the streaming line, status, input or a permission prompt)
//! is redrawn, inside synchronized-output markers so it does not flicker.

use std::io::{self, Stdout, Write};

use crossterm::cursor::{MoveToColumn, MoveUp};
use crossterm::style::Print;
use crossterm::terminal::{BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate};
use crossterm::{QueueableCommand, queue};

pub struct Screen {
    out: Stdout,
    /// Rows the live block took when last drawn.
    block_rows: u16,
    /// The row of the block the cursor was left on.
    cursor_row: u16,
}

/// The live block: its lines (each at most one terminal row wide) and where
/// the cursor goes, as (row, column).
pub struct Block {
    pub lines: Vec<String>,
    pub cursor: (u16, u16),
}

impl Screen {
    pub fn new() -> Self {
        Self {
            out: io::stdout(),
            block_rows: 0,
            cursor_row: 0,
        }
    }

    /// Prints finished lines above the live block, then redraws the block.
    pub fn print_above(&mut self, lines: &[String], block: &Block) -> io::Result<()> {
        self.out.queue(BeginSynchronizedUpdate)?;
        self.erase_block()?;
        for line in lines {
            queue!(self.out, Print(line), Print("\r\n"))?;
        }
        self.draw_block(block)?;
        self.out.queue(EndSynchronizedUpdate)?;
        self.out.flush()
    }

    /// Redraws only the live block.
    pub fn redraw(&mut self, block: &Block) -> io::Result<()> {
        self.print_above(&[], block)
    }

    /// Writes raw bytes, such as an inline image, above the live block.
    pub fn print_raw_above(&mut self, bytes: &str, block: &Block) -> io::Result<()> {
        self.erase_block()?;
        queue!(self.out, Print(bytes), Print("\r\n"))?;
        self.draw_block(block)?;
        self.out.flush()
    }

    /// Clears the live block, leaving the cursor where it started; used on exit.
    pub fn finish(&mut self) -> io::Result<()> {
        self.erase_block()?;
        self.block_rows = 0;
        self.cursor_row = 0;
        self.out.flush()
    }

    fn erase_block(&mut self) -> io::Result<()> {
        if self.cursor_row > 0 {
            self.out.queue(MoveUp(self.cursor_row))?;
        }
        queue!(self.out, MoveToColumn(0), Clear(ClearType::FromCursorDown))
    }

    fn draw_block(&mut self, block: &Block) -> io::Result<()> {
        let last = block.lines.len().saturating_sub(1);
        for (index, line) in block.lines.iter().enumerate() {
            self.out.queue(Print(line))?;
            if index < last {
                self.out.queue(Print("\r\n"))?;
            }
        }
        let rows = u16::try_from(block.lines.len()).unwrap_or(u16::MAX);
        let (cursor_row, cursor_column) = block.cursor;
        let rows_below_cursor = rows.saturating_sub(1).saturating_sub(cursor_row);
        if rows_below_cursor > 0 {
            self.out.queue(MoveUp(rows_below_cursor))?;
        }
        self.out.queue(MoveToColumn(cursor_column))?;
        self.block_rows = rows;
        self.cursor_row = cursor_row.min(rows.saturating_sub(1));
        Ok(())
    }
}

/// Splits text into rows of at most `width` terminal columns.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(2);
    let mut rows = Vec::new();
    for line in text.split('\n') {
        let mut row = String::new();
        let mut used = 0;
        for character in line.chars() {
            let columns = char_width(character);
            if used + columns > width {
                rows.push(std::mem::take(&mut row));
                used = 0;
            }
            row.push(character);
            used += columns;
        }
        rows.push(row);
    }
    rows
}

/// The terminal columns the text takes.
pub fn display_width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

/// Columns a character takes: two for East Asian wide characters and most
/// emoji, none for combining marks, one otherwise. A small table rather
/// than a crate: it covers the scripts a model answers in, Bangla included.
fn char_width(character: char) -> usize {
    match u32::from(character) {
        0x0300..=0x036F
        | 0x0981
        | 0x09BC
        | 0x09C1..=0x09C4
        | 0x09CD
        | 0x09E2..=0x09E3
        | 0x200B..=0x200F
        | 0xFE00..=0xFE0F => 0,
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_splits_long_lines_and_keeps_empty_ones() {
        assert_eq!(wrap("abcdef\n\nxy", 4), ["abcd", "ef", "", "xy"]);
    }

    #[test]
    fn wide_characters_take_two_columns() {
        assert_eq!(wrap("你好世界", 5), ["你好", "世界"]);
        assert_eq!(display_width("a你"), 3);
    }
}
