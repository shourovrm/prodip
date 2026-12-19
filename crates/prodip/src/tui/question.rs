//! The dialog for the model's questions, as in Claude Code: each question
//! shows its options and a row for typing an answer of your own; questions
//! come one after another and the answers go back together.

use std::collections::BTreeSet;

use prodip_core::question::Question;
use tokio::sync::oneshot;

use super::text::{ACCENT, DIM, Line, SELECTED_BACKGROUND, Style};

pub struct QuestionDialog {
    questions: Vec<Question>,
    answers: Vec<String>,
    cursor: usize,
    /// Options marked in a multi-choice question.
    marked: BTreeSet<usize>,
    typed: String,
    reply: Option<oneshot::Sender<Option<Vec<String>>>>,
}

/// What a key did to the dialog.
#[derive(Debug, PartialEq, Eq)]
pub enum Progress {
    Open,
    Done,
}

impl QuestionDialog {
    pub fn new(questions: Vec<Question>, reply: oneshot::Sender<Option<Vec<String>>>) -> Self {
        Self {
            questions,
            answers: Vec::new(),
            cursor: 0,
            marked: BTreeSet::new(),
            typed: String::new(),
            reply: Some(reply),
        }
    }

    fn question(&self) -> Option<&Question> {
        self.questions.get(self.answers.len())
    }

    /// The options and then the row for an answer of your own.
    fn row_count(&self) -> usize {
        self.question()
            .map_or(0, |question| question.options.len() + 1)
    }

    fn on_own_answer(&self) -> bool {
        self.cursor + 1 == self.row_count()
    }

    pub fn up(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn down(&mut self) {
        self.cursor = (self.cursor + 1).min(self.row_count().saturating_sub(1));
    }

    /// Typing goes to the answer of your own; Space marks a multi-choice option.
    pub fn type_char(&mut self, character: char) {
        let multi = self
            .question()
            .is_some_and(|question| question.multi_select);
        if character == ' ' && multi && !self.on_own_answer() {
            if !self.marked.remove(&self.cursor) {
                self.marked.insert(self.cursor);
            }
            return;
        }
        if !self.on_own_answer() {
            self.cursor = self.row_count().saturating_sub(1);
        }
        self.typed.push(character);
    }

    pub fn backspace(&mut self) {
        self.typed.pop();
    }

    /// Enter: answers this question and moves to the next, or sends them all.
    pub fn enter(&mut self) -> Progress {
        if self.on_own_answer() {
            let typed = std::mem::take(&mut self.typed);
            return self.answer(typed);
        }
        let Some(question) = self.question() else {
            return Progress::Done;
        };
        let answer = if question.multi_select {
            let labels: Vec<&str> = self
                .marked
                .iter()
                .filter_map(|index| question.options.get(*index))
                .map(|option| option.label.as_str())
                .collect();
            labels.join(", ")
        } else {
            question.options[self.cursor].label.clone()
        };
        self.answer(answer)
    }

    /// Records the answer to the current question; sends them all after the last.
    fn answer(&mut self, answer: String) -> Progress {
        self.answers.push(answer);
        self.cursor = 0;
        self.marked.clear();
        if self.answers.len() < self.questions.len() {
            return Progress::Open;
        }
        let answers = std::mem::take(&mut self.answers);
        self.send(Some(answers));
        Progress::Done
    }

    /// Esc: the questions go back unanswered.
    pub fn dismiss(&mut self) {
        self.send(None);
    }

    fn send(&mut self, answers: Option<Vec<String>>) {
        if let Some(reply) = self.reply.take() {
            // The run may be gone (Esc), and then nobody listens.
            let _ = reply.send(answers);
        }
    }

    pub fn lines(&self) -> Vec<Line> {
        let Some(question) = self.question() else {
            return Vec::new();
        };
        let progress = format!(
            "Question {} of {}",
            self.answers.len() + 1,
            self.questions.len()
        );
        let mut lines = vec![
            Line::styled(
                &format!("{progress} · {}", question.header),
                Style::color(DIM),
            ),
            Line::styled(&question.question, Style::color(ACCENT).bold()),
        ];
        for (index, option) in question.options.iter().enumerate() {
            let mark = match (question.multi_select, self.marked.contains(&index)) {
                (true, true) => "[x] ",
                (true, false) => "[ ] ",
                (false, _) => "",
            };
            let mut line = Line::plain(&format!("{}{mark}{}", self.pointer(index), option.label));
            line.push(&format!("  {}", option.description), Style::color(DIM));
            lines.push(self.highlighted(line, index));
        }
        let own = format!(
            "{}Your own answer: {}▏",
            self.pointer(question.options.len()),
            self.typed
        );
        lines.push(self.highlighted(Line::plain(&own), question.options.len()));
        let keys = if question.multi_select {
            "↑↓ move · Space marks · Enter answers · Esc skips"
        } else {
            "↑↓ move · Enter answers · type your own · Esc skips"
        };
        lines.push(Line::styled(keys, Style::color(DIM)));
        lines
    }

    fn pointer(&self, index: usize) -> &'static str {
        if index == self.cursor { "› " } else { "  " }
    }

    fn highlighted(&self, mut line: Line, index: usize) -> Line {
        if index != self.cursor {
            return line;
        }
        for span in &mut line.spans {
            span.style.background = Some(SELECTED_BACKGROUND);
        }
        line.filled(SELECTED_BACKGROUND)
    }
}
