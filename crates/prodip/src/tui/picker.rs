//! A list to choose from, filtered as you type: models, sessions. In a
//! multi-choice list Space or Enter marks an item and Ctrl+S saves, as in
//! pi's scoped-models list. As in pi, the keys and whether the marks are saved
//! stay in a footer under the list.

use std::collections::BTreeSet;

use super::text::{ACCENT, DIM, Line, SELECTED_BACKGROUND, SELECTED_TEXT, Style, truncate};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerItem {
    /// What the choice stands for, such as a model id or a session path.
    pub key: String,
    pub label: String,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct Picker {
    pub title: String,
    items: Vec<PickerItem>,
    query: String,
    cursor: usize,
    multi: bool,
    chosen: BTreeSet<String>,
    /// The marks as last saved, to tell the user about unsaved ones.
    saved: BTreeSet<String>,
}

impl Picker {
    pub fn single(title: &str, items: Vec<PickerItem>) -> Self {
        Self {
            title: title.to_string(),
            items,
            query: String::new(),
            cursor: 0,
            multi: false,
            chosen: BTreeSet::new(),
            saved: BTreeSet::new(),
        }
    }

    pub fn multi(title: &str, items: Vec<PickerItem>, chosen: &[String]) -> Self {
        let mut picker = Self::single(title, items);
        picker.multi = true;
        picker.chosen = chosen.iter().cloned().collect();
        picker.saved = picker.chosen.clone();
        picker
    }

    /// Records the current marks as saved.
    pub fn mark_saved(&mut self) {
        self.saved = self.chosen.clone();
    }

    /// The items whose label or key holds every word of the search.
    pub fn matches(&self) -> Vec<&PickerItem> {
        let query = self.query.to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        self.items
            .iter()
            .filter(|item| {
                let haystack = format!("{} {}", item.key, item.label).to_lowercase();
                words.iter().all(|word| haystack.contains(word))
            })
            .collect()
    }

    pub fn current(&self) -> Option<&PickerItem> {
        self.matches().get(self.cursor).copied()
    }

    pub fn up(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn down(&mut self) {
        self.cursor = (self.cursor + 1).min(self.matches().len().saturating_sub(1));
    }

    pub fn type_char(&mut self, character: char) {
        self.query.push(character);
        self.cursor = 0;
    }

    pub fn backspace(&mut self) {
        self.query.pop();
        self.cursor = 0;
    }

    pub fn is_multi(&self) -> bool {
        self.multi
    }

    /// Marks or unmarks the item under the cursor.
    pub fn toggle(&mut self) {
        let Some(key) = self.current().map(|item| item.key.clone()) else {
            return;
        };
        if !self.chosen.remove(&key) {
            self.chosen.insert(key);
        }
    }

    /// The marked keys, in the list's order.
    pub fn chosen(&self) -> Vec<String> {
        self.items
            .iter()
            .filter(|item| self.chosen.contains(&item.key))
            .map(|item| item.key.clone())
            .collect()
    }

    /// The title and search line, as many matching rows as fit, scrolled so
    /// the cursor stays in view, then the footer.
    pub fn lines(&self, height: usize, width: usize) -> Vec<Line> {
        let mut lines = vec![
            Line::styled(&self.title, Style::color(ACCENT).bold()),
            Line::styled(&format!("search: {}▏", self.query), Style::color(DIM)),
        ];
        let matches = self.matches();
        let rows = height.saturating_sub(4).max(1);
        let first = self.cursor.saturating_sub(rows - 1);
        for (index, item) in matches.iter().enumerate().skip(first).take(rows) {
            lines.push(self.row(item, index == self.cursor, width));
        }
        if matches.is_empty() {
            lines.push(Line::styled("  nothing matches", Style::color(DIM)));
        }
        lines.extend(self.footer(matches.len()));
        lines
    }

    /// `(3/120) · 4 marked · saved`, then the keys.
    fn footer(&self, match_count: usize) -> [Line; 2] {
        let position = if match_count == 0 { 0 } else { self.cursor + 1 };
        let mut state = Line::styled(&format!("  ({position}/{match_count})"), Style::color(DIM));
        if self.multi {
            state.push(
                &format!(" · {} marked · ", self.chosen.len()),
                Style::color(DIM),
            );
            if self.chosen == self.saved {
                state.push("saved", Style::color(DIM));
            } else {
                state.push("unsaved", Style::color(ACCENT));
            }
        }
        let keys = if self.multi {
            "  type to search · Space or Enter marks · Ctrl+S saves · Esc closes"
        } else {
            "  type to search · Enter chooses · Esc closes"
        };
        [state, Line::styled(keys, Style::color(DIM))]
    }

    fn row(&self, item: &PickerItem, under_cursor: bool, width: usize) -> Line {
        let mark = match (self.multi, self.chosen.contains(&item.key)) {
            (true, true) => "[x] ",
            (true, false) => "[ ] ",
            (false, _) => "",
        };
        let pointer = if under_cursor { "› " } else { "  " };
        let label = format!("{pointer}{mark}{}", item.label);
        let detail = truncate(
            &item.detail,
            width.saturating_sub(label.chars().count() + 3),
        );
        // The terminal's own text colour can be as dark as the selection.
        let label_style = if under_cursor {
            Style::color(SELECTED_TEXT)
        } else {
            Style::default()
        };
        let mut line = Line::default();
        line.push(&label, label_style);
        line.push(&format!("  {detail}"), Style::color(DIM));
        if under_cursor {
            line = line.filled(SELECTED_BACKGROUND);
            for span in &mut line.spans {
                span.style.background = Some(SELECTED_BACKGROUND);
            }
        }
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &str) -> PickerItem {
        PickerItem {
            key: key.to_string(),
            label: key.to_string(),
            detail: String::new(),
        }
    }

    #[test]
    fn every_search_word_must_match() {
        let mut picker = Picker::single(
            "models",
            vec![
                item("qwen/qwen4-35b"),
                item("z-ai/glm-5"),
                item("qwen/qwen4-max"),
            ],
        );
        for character in "qwen max".chars() {
            picker.type_char(character);
        }
        let keys: Vec<&str> = picker
            .matches()
            .iter()
            .map(|item| item.key.as_str())
            .collect();
        assert_eq!(keys, ["qwen/qwen4-max"]);
    }

    #[test]
    fn marks_come_back_in_list_order() {
        let mut picker = Picker::multi(
            "scoped",
            vec![item("a"), item("b"), item("c")],
            &["c".to_string()],
        );
        picker.toggle();
        assert_eq!(picker.chosen(), ["a", "c"]);
    }

    #[test]
    fn the_footer_tells_unsaved_marks_from_saved_ones() {
        let mut picker = Picker::multi("scoped", vec![item("a"), item("b")], &[]);
        let footer = |picker: &Picker| picker.lines(10, 60)[4].text();
        assert_eq!(footer(&picker), "  (1/2) · 0 marked · saved");
        picker.toggle();
        assert_eq!(footer(&picker), "  (1/2) · 1 marked · unsaved");
        picker.mark_saved();
        assert_eq!(footer(&picker), "  (1/2) · 1 marked · saved");
    }
}
