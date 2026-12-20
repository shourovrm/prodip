//! The window's layout, from the bottom up as in pi and Claude Code: a
//! footer (folder, context, model, account), the input box between two rules,
//! then any open window, question or suggestion list, and the conversation
//! filling the rest, scrolled with the wheel or Page Up and Page Down.

use std::io;
use std::time::Instant;

use prodip_core::account::Account;
use prodip_core::config::{Config, Mode, StatusItem};
use prodip_core::message::Part;
use prodip_core::permissions::Suggestion;
use prodip_core::providers::Provider;
use prodip_core::tool::Request;
use tokio::sync::oneshot;

use super::complete::Suggestion as Completion;
use super::editor::Editor;
use super::frame::{Frame, Screen};
use super::picker::Picker;
use super::question::QuestionDialog;
use super::settings::Panel;
use super::text::{
    ACCENT, BORDER, CLAY, DIM, Line, SELECTED_BACKGROUND, Style, display_width, truncate, wrap,
    wrap_line,
};
use super::transcript::Transcript;
use prodip_core::agent::Approval;

const INPUT_PROMPT: &str = "› ";
const SPINNER: [char; 4] = ['◐', '◓', '◑', '◒'];
const MAX_INPUT_ROWS: usize = 8;
/// A window takes at most this share of the screen's height, in tenths.
const WINDOW_TENTHS: usize = 6;

pub struct PendingPermission {
    pub request: Request,
    pub suggestion: Option<Suggestion>,
    pub reply: oneshot::Sender<Approval>,
}

/// What a picker is choosing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Model,
    ScopedModels,
    BackgroundModel,
    Resume,
    Memory,
    Login,
    Logout,
    Provider,
}

/// A window over the conversation; keys go to it while it is open.
pub enum Window {
    Picker(Picker, Purpose),
    Settings(Panel),
    Question(QuestionDialog),
    Text {
        title: String,
        lines: Vec<Line>,
        scroll: usize,
    },
    /// An API key being typed or pasted for `/login`, shown as dots.
    KeyEntry {
        provider: &'static Provider,
        key: String,
    },
}

/// A mouse selection in screen cells, from where the button went down.
#[derive(Debug, Clone, Copy)]
pub struct Selection {
    pub start: (u16, u16),
    pub end: (u16, u16),
}

pub struct Ui {
    pub screen: Screen,
    pub size: (u16, u16),
    pub transcript: Transcript,
    pub editor: Editor,
    pub config: Config,
    pub mode: Mode,
    pub model: String,
    pub folder: String,
    pub title: Option<String>,
    pub prompt_tokens: u64,
    /// True until the first answer reports the real prompt size.
    pub tokens_estimated: bool,
    pub total_cost: f64,
    pub account: Option<Account>,
    pub context_window: Option<u64>,
    pub working_since: Option<Instant>,
    pub permission: Option<PendingPermission>,
    pub window: Option<Window>,
    /// Messages typed during a run, sent together when it ends.
    pub queued: Vec<(String, Vec<Part>)>,
    pub completions: Vec<Completion>,
    /// The project's files for `@` suggestions, listed when first needed.
    pub files: Option<Vec<String>>,
    pub completion_cursor: usize,
    /// Lines scrolled up from the bottom of the conversation.
    pub scroll: usize,
    pub selection: Option<Selection>,
    /// A short message in the footer, such as "Copied", and when it appeared.
    pub flash: Option<(String, Instant)>,
    pub pictures: bool,
    pub next_picture_id: u32,
    /// The conversation's rows on screen at the last draw, for scrolling by a page.
    pub transcript_rows: usize,
}

impl Ui {
    pub fn new(size: (u16, u16), config: &Config, model: String, folder: String) -> Self {
        Self {
            screen: Screen::default(),
            size,
            transcript: Transcript::default(),
            editor: Editor::default(),
            config: config.clone(),
            mode: config.permissions.mode,
            model,
            folder,
            title: None,
            prompt_tokens: 0,
            tokens_estimated: true,
            total_cost: 0.0,
            account: None,
            context_window: config.compact.context_window,
            working_since: None,
            permission: None,
            window: None,
            queued: Vec::new(),
            completions: Vec::new(),
            files: None,
            completion_cursor: 0,
            scroll: 0,
            selection: None,
            flash: None,
            pictures: super::picture::supported(),
            next_picture_id: 1,
            transcript_rows: 0,
        }
    }

    pub fn flash(&mut self, text: &str) {
        self.flash = Some((text.to_string(), Instant::now()));
    }

    /// Lays out and draws the whole window.
    pub fn draw(&mut self) -> io::Result<()> {
        let (width, height) = self.size;
        let columns = usize::from(width.max(20));
        let footer = self.footer(columns);
        let (input, cursor_in_input) = self.input_box(columns);
        let middle = self.middle(columns, usize::from(height));
        let fixed = footer.len() + input.len() + middle.len();
        let rows = usize::from(height).saturating_sub(fixed);
        self.transcript_rows = rows;
        let mut frame = Frame::new(width, height);
        let mut row = 0;
        for line in self.conversation(columns, rows) {
            frame.draw(to_u16(row), 0, &line);
            row += 1;
        }
        row = rows;
        for line in middle.iter().chain(&input) {
            frame.draw(to_u16(row), 0, line);
            row += 1;
        }
        let input_top = rows + middle.len();
        for line in &footer {
            frame.draw(to_u16(row), 0, line);
            row += 1;
        }
        if let Some(selection) = self.selection {
            let (start, end) = ordered(selection.start, selection.end);
            frame.highlight(start, end);
        }
        let cursor = self
            .window
            .is_none()
            .then(|| (to_u16(input_top + cursor_in_input.0), cursor_in_input.1));
        self.screen.show(frame, cursor)
    }

    /// The text currently selected on screen, read from the last frame.
    pub fn selected_text(&self) -> Option<String> {
        let selection = self.selection?;
        let (start, end) = ordered(selection.start, selection.end);
        self.screen
            .last()
            .map(|frame| frame.text_between(start, end))
    }

    /// The conversation's visible rows, from the top of the window down, so
    /// the banner opens at the top; empty rows fill the space above the
    /// input until the conversation reaches it. A marker shows when scrolled
    /// up, and a picture cut by the edge is left out rather than drawn over
    /// the input.
    fn conversation(&mut self, columns: usize, rows: usize) -> Vec<Line> {
        let (mut lines, total) = self.transcript.visible(columns, self.scroll, rows);
        self.scroll = self.scroll.min(total.saturating_sub(rows));
        let visible = lines.len();
        for (index, line) in lines.iter_mut().enumerate() {
            let fits = line
                .picture
                .is_some_and(|place| index + usize::from(place.rows) <= visible);
            if !fits {
                line.picture = None;
            }
        }
        let blank_rows = rows.saturating_sub(lines.len());
        let mut padded = lines;
        padded.extend(vec![Line::default(); blank_rows]);
        if self.scroll > 0
            && let Some(last) = padded.last_mut()
        {
            let marker = format!("  ↓ {} more lines below · Ctrl+End jumps down", self.scroll);
            *last = Line::styled(&marker, Style::color(ACCENT).on(SELECTED_BACKGROUND))
                .filled(SELECTED_BACKGROUND);
        }
        padded
    }

    /// The area between the conversation and the input: an open window, a
    /// permission question, suggestions, and queued messages.
    fn middle(&self, columns: usize, height: usize) -> Vec<Line> {
        let room = height * WINDOW_TENTHS / 10;
        let mut lines = Vec::new();
        if let Some(window) = &self.window {
            lines.push(rule(columns, BORDER));
            lines.extend(window_lines(
                window,
                &self.config,
                room.saturating_sub(1),
                columns,
            ));
        }
        if let Some(pending) = &self.permission {
            lines.extend(permission_lines(pending, columns));
        }
        lines.extend(self.completion_lines(columns));
        for (text, _) in &self.queued {
            let first_line = text.lines().next().unwrap_or_default();
            lines.push(Line::styled(
                &format!("↳ queued: {first_line}"),
                Style::color(DIM),
            ));
        }
        lines.truncate(room);
        lines
    }

    /// The suggestions for the word being typed, the chosen one marked.
    fn completion_lines(&self, columns: usize) -> Vec<Line> {
        let name_width = self
            .completions
            .iter()
            .map(|completion| display_width(&completion.replacement))
            .max()
            .unwrap_or(0);
        let mut lines = Vec::new();
        for (index, completion) in self.completions.iter().enumerate() {
            let pointer = if index == self.completion_cursor {
                "› "
            } else {
                "  "
            };
            let name = format!("{pointer}{:<name_width$}", completion.replacement);
            let mut line = Line::styled(&name, Style::color(CLAY));
            let detail = truncate(&completion.detail, columns.saturating_sub(name_width + 4));
            line.push(&format!("  {detail}"), Style::color(DIM));
            lines.push(line);
        }
        lines
    }

    /// The input between two rules, and the cursor inside it as (row, column).
    fn input_box(&self, columns: usize) -> (Vec<Line>, (usize, u16)) {
        let (rows, (cursor_row, cursor_column)) =
            input_rows(self.editor.text(), self.editor.cursor_position(), columns);
        let first = (cursor_row + 1).saturating_sub(MAX_INPUT_ROWS);
        let mut lines = vec![rule(columns, BORDER)];
        lines.extend(
            rows.iter()
                .skip(first)
                .take(MAX_INPUT_ROWS)
                .map(|row| Line::plain(row)),
        );
        lines.push(rule(columns, BORDER));
        (lines, (1 + cursor_row - first, to_u16(cursor_column)))
    }

    /// Three lines, as in pi: the folder and title; the context and model;
    /// the account, the session cost and what is running.
    fn footer(&self, columns: usize) -> Vec<Line> {
        let shows = |item: StatusItem| self.config.statusline.show.contains(&item);
        let title = self.title.clone().unwrap_or_default();
        let first = spread(&self.folder, &title, columns, Style::color(DIM));
        let context = if shows(StatusItem::Context) {
            self.context_text()
        } else {
            String::new()
        };
        let second = spread(&context, &self.model_text(), columns, Style::color(DIM));
        vec![first, second, self.activity_line(columns)]
    }

    /// `(provider) model · mode`, as far as the footer shows them.
    fn model_text(&self) -> String {
        let shows = |item: StatusItem| self.config.statusline.show.contains(&item);
        let mut parts = Vec::new();
        if shows(StatusItem::Model) {
            parts.push(format!("({}) {}", self.config.provider, self.model));
        }
        if shows(StatusItem::Mode) {
            parts.push(mode_name(self.mode).to_string());
        }
        parts.join(" · ")
    }

    fn activity_line(&self, columns: usize) -> Line {
        let mut parts = Vec::new();
        if let Some(since) = self.working_since {
            let frame = SPINNER
                [usize::try_from(since.elapsed().as_millis() / 150).unwrap_or(0) % SPINNER.len()];
            parts.push(format!(
                "{frame} working {}s · Esc stops · Ctrl+Enter sends now",
                since.elapsed().as_secs()
            ));
        }
        if let Some((text, at)) = &self.flash
            && at.elapsed().as_secs() < 3
        {
            parts.push(text.clone());
        }
        let mut money = Vec::new();
        for item in &self.config.statusline.show {
            money.extend(self.money_item(*item));
        }
        spread(
            &parts.join(" · "),
            &money.join(" · "),
            columns,
            Style::color(DIM),
        )
    }

    fn money_item(&self, item: StatusItem) -> Option<String> {
        match item {
            StatusItem::Cost => Some(format!("${:.4} session", self.total_cost)),
            StatusItem::Balance => self
                .account
                .map(|account| format!("${:.2} left", account.balance)),
            StatusItem::Today => self
                .account
                .map(|account| format!("${:.2} today", account.today)),
            StatusItem::Month => self
                .account
                .map(|account| format!("${:.2} this month", account.month)),
            StatusItem::KeyLimit => self
                .account
                .and_then(|account| account.key_limit_left)
                .map(|left| format!("${left:.2} key limit left")),
            StatusItem::Model | StatusItem::Mode | StatusItem::Context => None,
        }
    }

    /// `12.5%/262k (auto 50%)` as in pi, or the token count while the
    /// window is unknown. `~` marks an estimate made before the first answer.
    fn context_text(&self) -> String {
        let estimate = if self.tokens_estimated { "~" } else { "" };
        let auto = if self.config.compact.auto {
            format!(" (auto {}%)", self.config.compact.at_percent)
        } else {
            String::new()
        };
        match self.context_window.filter(|window| *window > 0) {
            Some(window) => {
                let tenths = self.prompt_tokens * 1000 / window;
                format!(
                    "{estimate}{}.{}%/{}k{auto}",
                    tenths / 10,
                    tenths % 10,
                    window / 1000
                )
            }
            None => format!("{estimate}{} tokens{auto}", self.prompt_tokens),
        }
    }
}

fn window_lines(window: &Window, config: &Config, room: usize, columns: usize) -> Vec<Line> {
    match window {
        Window::Picker(picker, _) => picker.lines(room, columns),
        Window::Settings(panel) => panel.lines(config),
        Window::Question(dialog) => dialog
            .lines()
            .iter()
            .flat_map(|line| wrap_line(line, columns, 2))
            .collect(),
        Window::Text {
            title,
            lines,
            scroll,
        } => {
            let mut shown = vec![Line::styled(
                &format!("{title}  (↑↓ scroll · Esc closes)"),
                Style::color(ACCENT).bold(),
            )];
            let wrapped: Vec<Line> = lines
                .iter()
                .flat_map(|line| wrap_line(line, columns, 2))
                .collect();
            shown.extend(
                wrapped
                    .into_iter()
                    .skip(*scroll)
                    .take(room.saturating_sub(1)),
            );
            shown
        }
        Window::KeyEntry { provider, key } => key_entry_lines(provider, key, columns),
    }
}

fn key_entry_lines(provider: &Provider, key: &str, columns: usize) -> Vec<Line> {
    let dots = "•".repeat(key.chars().count().min(columns.saturating_sub(4)));
    let note = format!(
        "Type or paste it. Prodip saves it in credentials.json, readable only by \
         you; ${} works too.",
        provider.key_env
    );
    let mut lines = vec![
        Line::styled(
            &format!("API key for {}  (Enter saves · Esc cancels)", provider.name),
            Style::color(ACCENT).bold(),
        ),
        Line::plain(&format!("{dots}▏")),
    ];
    lines.extend(wrap_line(
        &Line::styled(&note, Style::color(DIM)),
        columns,
        2,
    ));
    lines
}

fn permission_lines(pending: &PendingPermission, columns: usize) -> Vec<Line> {
    let mut lines = vec![rule(columns, ACCENT)];
    let question = format!(
        "Allow {}: {} ?",
        pending.request.tool, pending.request.subject
    );
    for text_line in question.lines() {
        lines.extend(wrap_line(
            &Line::styled(text_line, Style::color(CLAY)),
            columns,
            2,
        ));
    }
    lines.push(Line::plain("  [1/y] Yes"));
    if let Some(suggestion) = &pending.suggestion {
        let offer = if suggestion.keep {
            format!(
                "Yes, and don't ask again for {} in this project",
                suggestion.rule
            )
        } else {
            "Yes, and allow all edits in this project for the session".to_string()
        };
        lines.push(Line::plain(&format!("  [2/a] {offer}")));
    }
    lines.push(Line::plain(
        "  [3/n] No, and tell Prodip what to do instead",
    ));
    lines
}

/// The input's rows and the cursor inside them as (row, column).
fn input_rows(
    text: &str,
    (cursor_line, cursor_column): (usize, usize),
    columns: usize,
) -> (Vec<String>, (usize, usize)) {
    let lead_width = display_width(INPUT_PROMPT);
    let inner = columns.saturating_sub(lead_width).max(2);
    let mut rows = Vec::new();
    let mut cursor = (0, lead_width);
    for (line_index, text_line) in text.split('\n').enumerate() {
        if line_index == cursor_line {
            let before: String = text_line.chars().take(cursor_column).collect();
            let wrapped = wrap(&before, inner);
            let used = wrapped.last().map_or(0, |row| display_width(row));
            let row = rows.len() + wrapped.len().saturating_sub(1);
            cursor = if used >= inner {
                (row + 1, lead_width)
            } else {
                (row, lead_width + used)
            };
        }
        for chunk in wrap(text_line, inner) {
            let lead = if rows.is_empty() { INPUT_PROMPT } else { "  " };
            rows.push(format!("{lead}{chunk}"));
        }
    }
    (rows, cursor)
}

pub fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Default => "ask before changes",
        Mode::AcceptEdits => "accept edits",
        Mode::Plan => "plan (read-only)",
        Mode::Bypass => "bypass permissions",
    }
}

fn rule(columns: usize, color: crossterm::style::Color) -> Line {
    Line::styled(&"─".repeat(columns), Style::color(color))
}

/// `left` at the left edge and `right` at the right edge of one row.
fn spread(left: &str, right: &str, columns: usize, style: Style) -> Line {
    let right = truncate(right, columns / 2);
    let left = truncate(left, columns.saturating_sub(display_width(&right) + 1));
    let gap = columns.saturating_sub(display_width(&left) + display_width(&right));
    Line::styled(&format!("{left}{}{right}", " ".repeat(gap)), style)
}

fn ordered(first: (u16, u16), second: (u16, u16)) -> ((u16, u16), (u16, u16)) {
    if first <= second {
        (first, second)
    } else {
        (second, first)
    }
}

fn to_u16(value: usize) -> u16 {
    u16::try_from(value).unwrap_or(u16::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cursor_moves_to_the_next_row_after_a_full_one() {
        let (rows, cursor) = input_rows("abcd", (0, 4), 6);
        assert_eq!(rows, ["› abcd"]);
        assert_eq!(cursor, (1, 2));
        let (_, cursor) = input_rows("ab", (0, 1), 20);
        assert_eq!(cursor, (0, 3));
    }

    #[test]
    fn spread_puts_text_at_both_edges() {
        assert_eq!(
            spread("left", "right", 12, Style::default()).text(),
            "left   right"
        );
    }
}
