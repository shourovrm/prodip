//! The input box: a small multi-line text editor with history and attached
//! pictures. It only holds text and a cursor; the screen draws it.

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
        self.cursor = self.text[..self.cursor]
            .rfind('\n')
            .map_or(0, |newline| newline + 1);
    }

    pub fn end(&mut self) {
        self.cursor = self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |newline| self.cursor + newline);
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

    pub fn history_back(&mut self) {
        let index = match self.history_index {
            None if self.history.is_empty() => return,
            None => self.history.len() - 1,
            Some(0) => 0,
            Some(index) => index - 1,
        };
        self.show_history(Some(index));
    }

    pub fn history_forward(&mut self) {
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
