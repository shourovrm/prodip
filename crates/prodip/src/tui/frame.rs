//! The full window as a grid of cells. Each frame is drawn into a fresh grid;
//! only the rows that changed since the last frame are written, inside one
//! synchronized update, so the screen does not flicker.

use std::io::{self, Write};

use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::queue;
use crossterm::style::{
    Attribute, Print, ResetColor, SetAttribute, SetAttributes, SetBackgroundColor,
    SetForegroundColor,
};
use crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate};

use super::picture;
use super::text::{Line, PicturePlace, Style, char_width};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Cell {
    /// One character, or empty for the second column of a wide one.
    text: String,
    style: Style,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            text: " ".to_string(),
            style: Style::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    width: u16,
    height: u16,
    cells: Vec<Cell>,
    /// Pictures to place after the text, with their screen row.
    pictures: Vec<(u16, PicturePlace)>,
}

impl Frame {
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            width,
            height,
            cells: vec![Cell::default(); usize::from(width) * usize::from(height)],
            pictures: Vec::new(),
        }
    }

    /// Draws a line at `row` from `column`, cut at the right edge.
    pub fn draw(&mut self, row: u16, column: u16, line: &Line) {
        if row >= self.height {
            return;
        }
        let mut x = usize::from(column);
        for span in &line.spans {
            for character in span.text.chars() {
                x += self.draw_char((row, x), character, span.style);
            }
        }
        if let Some(background) = line.fill {
            let blank = Cell {
                text: " ".to_string(),
                style: Style::default().on(background),
            };
            for fill_x in x..usize::from(self.width) {
                self.set(row, fill_x, blank.clone());
            }
        }
        if let Some(place) = line.picture {
            self.pictures.push((row, place));
        }
    }

    /// Changes the style of the cells from `start` to `end` (row, column),
    /// both included, in reading order; used to show a selection.
    pub fn highlight(&mut self, start: (u16, u16), end: (u16, u16)) {
        for index in self.index(start)..=self.index(end).min(self.cells.len() - 1) {
            self.cells[index].style.attributes.set(Attribute::Reverse);
        }
    }

    /// The text from `start` to `end` in reading order, rows joined with
    /// new lines and trailing spaces dropped.
    pub fn text_between(&self, start: (u16, u16), end: (u16, u16)) -> String {
        let mut rows = Vec::new();
        for row in start.0..=end.0.min(self.height.saturating_sub(1)) {
            let first = if row == start.0 { start.1 } else { 0 };
            let last = if row == end.0 { end.1 } else { self.width - 1 };
            let text: String = (first..=last.min(self.width - 1))
                .map(|column| self.cells[self.index((row, column))].text.as_str())
                .collect();
            rows.push(text.trim_end().to_string());
        }
        rows.join("\n")
    }

    /// The web address under `at`, found as a terminal finds one: the word
    /// there, joined with the rows above and below where wrapping cut it at
    /// the right edge.
    pub fn url_at(&self, (row, column): (u16, u16)) -> Option<String> {
        let (start, end) = self.word_bounds(row, usize::from(column))?;
        let mut word = self.text_of(row, start..end);
        let (mut top, mut top_start) = (row, start);
        while top > 0
            && self
                .first_word(top)
                .is_some_and(|(first, _)| first == top_start)
            && self.runs_to_edge(top - 1)
        {
            top -= 1;
            let (word_start, _) = self.word_bounds(top, usize::from(self.width) - 1)?;
            word.insert_str(0, &self.text_of(top, word_start..usize::from(self.width)));
            top_start = word_start;
        }
        let (mut bottom, mut bottom_end) = (row, end);
        while bottom_end == usize::from(self.width) && bottom + 1 < self.height {
            bottom += 1;
            let Some((first, last)) = self.first_word(bottom) else {
                break;
            };
            word.push_str(&self.text_of(bottom, first..last));
            bottom_end = last;
        }
        web_address(&word)
    }

    /// The columns of the word that covers `column`, end excluded.
    fn word_bounds(&self, row: u16, column: usize) -> Option<(usize, usize)> {
        let cells = self.row(row);
        if cells.get(column)?.text == " " {
            return None;
        }
        let start = cells[..column]
            .iter()
            .rposition(|cell| cell.text == " ")
            .map_or(0, |space| space + 1);
        let end = cells[column..]
            .iter()
            .position(|cell| cell.text == " ")
            .map_or(cells.len(), |space| column + space);
        Some((start, end))
    }

    /// The first word of `row`, after its indent.
    fn first_word(&self, row: u16) -> Option<(usize, usize)> {
        let column = self.row(row).iter().position(|cell| cell.text != " ")?;
        self.word_bounds(row, column)
    }

    fn runs_to_edge(&self, row: u16) -> bool {
        self.row(row).last().is_some_and(|cell| cell.text != " ")
    }

    fn text_of(&self, row: u16, columns: std::ops::Range<usize>) -> String {
        self.row(row)[columns]
            .iter()
            .map(|cell| cell.text.as_str())
            .collect()
    }

    fn index(&self, (row, column): (u16, u16)) -> usize {
        usize::from(row) * usize::from(self.width) + usize::from(column)
    }

    /// Draws one character and returns the columns it took: none when it
    /// is a combining mark or does not fit.
    fn draw_char(&mut self, (row, x): (u16, usize), character: char, style: Style) -> usize {
        // A tab or another control character would move the terminal's
        // cursor and shift the rest of the row.
        let character = if character.is_control() {
            ' '
        } else {
            character
        };
        let columns = char_width(character);
        if columns == 0 || x + columns > usize::from(self.width) {
            return 0;
        }
        self.set(
            row,
            x,
            Cell {
                text: character.to_string(),
                style,
            },
        );
        if columns == 2 {
            // The second column of a wide character is drawn by the first.
            self.set(
                row,
                x + 1,
                Cell {
                    text: String::new(),
                    style,
                },
            );
        }
        columns
    }

    fn set(&mut self, row: u16, x: usize, cell: Cell) {
        let index = usize::from(row) * usize::from(self.width) + x;
        self.cells[index] = cell;
    }

    fn row(&self, row: u16) -> &[Cell] {
        let start = usize::from(row) * usize::from(self.width);
        &self.cells[start..start + usize::from(self.width)]
    }
}

/// The `http://` or `https://` address in `word`, without the brackets
/// and punctuation of the sentence around it.
fn web_address(word: &str) -> Option<String> {
    let start = word.find("https://").or_else(|| word.find("http://"))?;
    let mut address = word[start..].trim_end_matches(['.', ',', ';', ':', '"', '\'', '>', ']']);
    // A closing bracket belongs to the address only when it opened one too.
    if address.ends_with(')') && !address.contains('(') {
        address = &address[..address.len() - 1];
    }
    Some(address.to_string())
}

/// Writes frames to the terminal, remembering the last one.
#[derive(Default)]
pub struct Screen {
    previous: Option<Frame>,
}

impl Screen {
    pub fn last(&self) -> Option<&Frame> {
        self.previous.as_ref()
    }

    /// Forgets the last frame so the next one is written whole, as after a
    /// resize.
    pub fn invalidate(&mut self) {
        self.previous = None;
    }

    pub fn show(&mut self, frame: Frame, cursor: Option<(u16, u16)>) -> io::Result<()> {
        let mut out = io::stdout().lock();
        queue!(out, BeginSynchronizedUpdate, Hide)?;
        let same_size = self.previous.as_ref().is_some_and(|previous| {
            previous.width == frame.width && previous.height == frame.height
        });
        for row in 0..frame.height {
            let unchanged = same_size
                && self
                    .previous
                    .as_ref()
                    .is_some_and(|previous| previous.row(row) == frame.row(row));
            if !unchanged {
                write_row(&mut out, &frame, row)?;
            }
        }
        let pictures_moved = self
            .previous
            .as_ref()
            .is_none_or(|previous| previous.pictures != frame.pictures);
        if pictures_moved {
            picture::place_all(&mut out, &frame.pictures)?;
        }
        if let Some((row, column)) = cursor {
            queue!(out, MoveTo(column, row), Show)?;
        }
        queue!(out, EndSynchronizedUpdate)?;
        out.flush()?;
        self.previous = Some(frame);
        Ok(())
    }
}

fn write_row(out: &mut impl Write, frame: &Frame, row: u16) -> io::Result<()> {
    queue!(out, MoveTo(0, row))?;
    let mut current = None;
    for cell in frame.row(row) {
        if cell.text.is_empty() {
            continue;
        }
        if current != Some(cell.style) {
            apply_style(out, cell.style)?;
            current = Some(cell.style);
        }
        queue!(out, Print(&cell.text))?;
    }
    queue!(out, SetAttribute(Attribute::Reset), ResetColor)
}

fn apply_style(out: &mut impl Write, style: Style) -> io::Result<()> {
    queue!(out, SetAttribute(Attribute::Reset), ResetColor)?;
    if let Some(color) = style.foreground {
        queue!(out, SetForegroundColor(color))?;
    }
    if let Some(color) = style.background {
        queue!(out, SetBackgroundColor(color))?;
    }
    queue!(out, SetAttributes(style.attributes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_finds_the_address_under_it_even_across_rows() {
        let mut frame = Frame::new(20, 3);
        frame.draw(0, 0, &Line::plain("go (https://a.io/x)"));
        frame.draw(1, 0, &Line::plain("  https://example.co"));
        frame.draw(2, 0, &Line::plain("  m/page. then more"));
        assert_eq!(frame.url_at((0, 8)).as_deref(), Some("https://a.io/x"));
        assert_eq!(frame.url_at((0, 1)), None);
        assert_eq!(
            frame.url_at((1, 5)).as_deref(),
            Some("https://example.com/page")
        );
        assert_eq!(
            frame.url_at((2, 3)).as_deref(),
            Some("https://example.com/page")
        );
        assert_eq!(frame.url_at((2, 15)), None);
    }

    #[test]
    fn wide_characters_take_two_cells_and_selection_reads_them_back() {
        let mut frame = Frame::new(6, 2);
        frame.draw(0, 0, &Line::plain("a你b"));
        frame.draw(1, 0, &Line::plain("next"));
        assert_eq!(frame.text_between((0, 0), (1, 1)), "a你b\nne");
    }

    #[test]
    fn control_characters_are_drawn_as_spaces() {
        let mut frame = Frame::new(4, 1);
        frame.draw(0, 0, &Line::plain("a\tb"));
        assert_eq!(frame.text_between((0, 0), (0, 3)), "a b");
    }

    #[test]
    fn text_past_the_edge_is_cut() {
        let mut frame = Frame::new(3, 1);
        frame.draw(0, 0, &Line::plain("abcdef"));
        assert_eq!(frame.text_between((0, 0), (0, 2)), "abc");
    }
}
