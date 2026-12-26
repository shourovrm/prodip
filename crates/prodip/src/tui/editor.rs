//! The input box: a small multi-line text editor with history and attached
//! pictures. It only holds text and a cursor; the screen draws it.

use std::ops::Range;

use prodip_core::message::Part;

#[derive(Debug, Default)]
pub struct Editor {
    text: String,
    /// A byte offset into `text`, always on a character boundary.
    cursor: usize,
    history: Vec<String>,
    /// Which history entry Up/Down is showing; None while editing new text.
    history_index: Option<usize>,
    images: Vec<Part>,
    /// The text the last cut removed, for `put_back`.
    last_cut: String,
}

impl Editor {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.images.is_empty()
    }

    pub fn insert(&mut self, text: &str) {
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    /// Replaces the text, with the cursor at its end; used by suggestions.
    pub fn set_text(&mut self, text: &str) {
        self.text = text.to_string();
        self.cursor = self.text.len();
    }

    pub fn attach_image(&mut self, image: Part) {
        self.images.push(image);
        self.insert(&format!("[image {}] ", self.images.len()));
    }

    pub fn backspace(&mut self) {
        let Some(previous) = self.previous_boundary() else {
            return;
        };
        self.text.replace_range(previous..self.cursor, "");
        self.cursor = previous;
    }

    pub fn delete(&mut self) {
        if let Some(next) = self.next_boundary() {
            self.text.replace_range(self.cursor..next, "");
        }
    }

    pub fn left(&mut self) {
        if let Some(previous) = self.previous_boundary() {
            self.cursor = previous;
        }
    }

    pub fn right(&mut self) {
        if let Some(next) = self.next_boundary() {
            self.cursor = next;
        }
    }

    pub fn home(&mut self) {
        self.cursor = self.line_start();
    }

    pub fn end(&mut self) {
        self.cursor = self.line_end();
    }

    pub fn word_left(&mut self) {
        self.cursor = self.previous_word_start();
    }

    pub fn word_right(&mut self) {
        self.cursor = self.next_word_end();
    }

    pub fn cut_word_left(&mut self) {
        self.cut(self.previous_word_start()..self.cursor);
    }

    pub fn cut_word_right(&mut self) {
        self.cut(self.cursor..self.next_word_end());
    }

    pub fn cut_to_line_start(&mut self) {
        self.cut(self.line_start()..self.cursor);
    }

    pub fn cut_to_line_end(&mut self) {
        self.cut(self.cursor..self.line_end());
    }

    /// Inserts the text the last cut removed.
    pub fn put_back(&mut self) {
        let text = self.last_cut.clone();
        self.insert(&text);
    }

    /// The line above, or from the first line the message sent before.
    pub fn up(&mut self) {
        let (line, column) = self.cursor_position();
        if line == 0 {
            self.history_back();
        } else {
            self.move_to(line - 1, column);
        }
    }

    /// The line below, or from the last line the message sent after.
    pub fn down(&mut self) {
        let (line, column) = self.cursor_position();
        if line == self.text.matches('\n').count() {
            self.history_forward();
        } else {
            self.move_to(line + 1, column);
        }
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.images.clear();
        self.history_index = None;
    }

    /// Empties the box and returns its text and pictures; the text joins the history.
    pub fn take(&mut self) -> (String, Vec<Part>) {
        let text = std::mem::take(&mut self.text);
        let images = std::mem::take(&mut self.images);
        if !text.trim().is_empty() && self.history.last() != Some(&text) {
            self.history.push(text.clone());
        }
        self.clear();
        (text, images)
    }

    fn history_back(&mut self) {
        let index = match self.history_index {
            None if self.history.is_empty() => return,
            None => self.history.len() - 1,
            Some(0) => 0,
            Some(index) => index - 1,
        };
        self.show_history(Some(index));
    }

    fn history_forward(&mut self) {
        match self.history_index {
            Some(index) if index + 1 < self.history.len() => self.show_history(Some(index + 1)),
            Some(_) => self.show_history(None),
            None => {}
        }
    }

    /// The cursor as (line, column in characters) within the text.
    pub fn cursor_position(&self) -> (usize, usize) {
        let before = &self.text[..self.cursor];
        let line = before.matches('\n').count();
        let column = before
            .rsplit('\n')
            .next()
            .unwrap_or_default()
            .chars()
            .count();
        (line, column)
    }

    fn show_history(&mut self, index: Option<usize>) {
        self.history_index = index;
        self.text = index
            .map(|index| self.history[index].clone())
            .unwrap_or_default();
        self.cursor = self.text.len();
    }

    /// Removes `range`, which starts or ends at the cursor, and keeps its
    /// text for `put_back`.
    fn cut(&mut self, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        self.cursor = range.start;
        self.last_cut = self.text.drain(range).collect();
    }

    /// Moves to `column` of `line`, or to the line's end when it is shorter.
    fn move_to(&mut self, line: usize, column: usize) {
        let line_start: usize = self
            .text
            .split_inclusive('\n')
            .take(line)
            .map(str::len)
            .sum();
        self.cursor = line_start;
        let line_end = self.line_end();
        self.cursor = self.text[line_start..line_end]
            .char_indices()
            .nth(column)
            .map_or(line_end, |(offset, _)| line_start + offset);
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor]
            .rfind('\n')
            .map_or(0, |newline| newline + 1)
    }

    fn line_end(&self) -> usize {
        self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |newline| self.cursor + newline)
    }

    /// Words end at white space, as Ctrl+W counts them in a shell.
    fn previous_word_start(&self) -> usize {
        let before = self.text[..self.cursor].trim_end();
        before
            .char_indices()
            .rfind(|(_, character)| character.is_whitespace())
            .map_or(0, |(index, space)| index + space.len_utf8())
    }

    fn next_word_end(&self) -> usize {
        let after = self.text[self.cursor..].trim_start();
        let word_start = self.text.len() - after.len();
        after
            .find(char::is_whitespace)
            .map_or(self.text.len(), |length| word_start + length)
    }

    fn previous_boundary(&self) -> Option<usize> {
        self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
    }

    fn next_boundary(&self) -> Option<usize> {
        self.text[self.cursor..]
            .chars()
            .next()
            .map(|character| self.cursor + character.len_utf8())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_respect_multibyte_characters() {
        let mut editor = Editor::default();
        editor.insert("প্রদীপ");
        editor.backspace();
        editor.left();
        editor.insert("x");
        assert_eq!(editor.text(), "প্রদxী");
    }

    #[test]
    fn home_and_end_stay_on_the_current_line() {
        let mut editor = Editor::default();
        editor.insert("one\ntwo");
        editor.home();
        assert_eq!(editor.cursor_position(), (1, 0));
        editor.end();
        assert_eq!(editor.cursor_position(), (1, 3));
    }

    #[test]
    fn words_are_cut_and_put_back() {
        let mut editor = Editor::default();
        editor.insert("fix প্রদীপ now ");
        editor.cut_word_left();
        assert_eq!(editor.text(), "fix প্রদীপ ");
        editor.word_left();
        editor.cut_word_right();
        assert_eq!(editor.text(), "fix  ");
        editor.put_back();
        assert_eq!(editor.text(), "fix প্রদীপ ");
    }

    #[test]
    fn line_cuts_stay_on_the_current_line() {
        let mut editor = Editor::default();
        editor.insert("one\ntwo three\nfour");
        editor.up();
        editor.cut_to_line_start();
        assert_eq!(editor.text(), "one\nthree\nfour");
        editor.cut_to_line_end();
        assert_eq!(editor.text(), "one\n\nfour");
    }

    #[test]
    fn up_and_down_move_by_line_before_they_reach_the_history() {
        let mut editor = Editor::default();
        editor.insert("sent");
        editor.take();
        editor.insert("ab\nlonger");
        editor.up();
        assert_eq!(editor.cursor_position(), (0, 2));
        editor.down();
        assert_eq!(editor.cursor_position(), (1, 2));
        editor.up();
        editor.up();
        assert_eq!(editor.text(), "sent");
    }

    #[test]
    fn history_walks_back_and_forward() {
        let mut editor = Editor::default();
        editor.insert("first");
        editor.take();
        editor.insert("second");
        editor.take();
        editor.history_back();
        assert_eq!(editor.text(), "second");
        editor.history_back();
        assert_eq!(editor.text(), "first");
        editor.history_forward();
        editor.history_forward();
        assert_eq!(editor.text(), "");
    }
}
