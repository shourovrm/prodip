//! The window's layout, from the bottom up as in pi and Claude Code: a
//! footer (see `status_bar`), the input box between two rules,
//! then any open window, question or suggestion list, and the conversation
//! filling the rest, scrolled with the wheel or Page Up and Page Down.

use std::io;
use std::path::PathBuf;
use std::time::Instant;

use prodip_core::account::Account;
use prodip_core::config::{Config, Mode};
use prodip_core::message::Part;
use prodip_core::peers::{PeerState, PeerStatus};
use prodip_core::permissions::Suggestion;
use prodip_core::providers::Provider;
use prodip_core::tool::Request;
use prodip_core::worktree::Worktree;
use tokio::sync::oneshot;

use super::agents::Subagent;
use super::complete::Suggestion as Completion;
use super::dashboard::Dashboard;
use super::editor::Editor;
use super::frame::{Frame, Screen};
use super::picker::Picker;
use super::question::QuestionDialog;
use super::settings::Panel;
use super::text::{
    ACCENT, BORDER, CLAY, DIM, Line, Style, display_width, truncate, wrap, wrap_line,
};
use super::theme;
use super::transcript::Transcript;
use prodip_core::agent::Approval;

const INPUT_PROMPT: &str = "› ";
const MAX_INPUT_ROWS: usize = 8;
/// A window takes at most this share of the screen's height, in tenths.
const WINDOW_TENTHS: usize = 6;

pub struct PendingPermission {
    pub request: Request,
    pub suggestion: Option<Suggestion>,
    pub reply: oneshot::Sender<Approval>,
}

impl PendingPermission {
    pub fn new(
        request: Request,
        suggestion: Option<Suggestion>,
        reply: oneshot::Sender<Approval>,
    ) -> Self {
        Self {
            request,
            suggestion,
            reply,
        }
    }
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
    /// Which model `/providers` is for.
    ProviderModels,
    /// That model's providers.
    ModelProviders,
    Rewind,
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
    /// A subagent's changes in its worktree, to merge or discard.
    Worktree {
        worktree: Worktree,
        lines: Vec<Line>,
        scroll: usize,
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
    pub project_dir: PathBuf,
    /// The project folder as shown, such as `~/repos/prodip`.
    pub folder: String,
    pub title: Option<String>,
    /// The project's git branch, for the status bar.
    pub branch: Option<String>,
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
    /// Keys for what is going on, such as a sign-in, kept under the input
    /// until cleared.
    pub hint: Option<String>,
    pub pictures: bool,
    pub next_picture_id: u32,
    /// The conversation's rows on screen at the last draw, for scrolling by a page.
    pub transcript_rows: usize,
    pub subagents: Vec<Subagent>,
    /// Subagent worktrees whose changes wait for the user to merge or discard.
    pub worktrees: Vec<Worktree>,
    pub dashboard: Option<Dashboard>,
    pub other_sessions: Vec<PeerStatus>,
    /// The other session the dashboard shows, and its last transcript lines.
    pub watched_session: Option<u32>,
    pub watched_tail: String,
    pub started_ms: u64,
    /// The `OpenRouter` upstream provider the model sticks to, for the cache.
    pub routed_provider: Option<String>,
}

impl Ui {
    pub fn new(size: (u16, u16), config: &Config, model: String, project_dir: PathBuf) -> Self {
        Self {
            screen: Screen::default(),
            size,
            transcript: Transcript::default(),
            editor: Editor::default(),
            config: config.clone(),
            mode: config.permissions.mode,
            model,
            folder: crate::home_relative(&project_dir),
            project_dir,
            title: None,
            branch: None,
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
            hint: None,
            pictures: super::picture::supported(),
            next_picture_id: 1,
            transcript_rows: 0,
            subagents: Vec::new(),
            worktrees: Vec::new(),
            dashboard: None,
            other_sessions: Vec::new(),
            watched_session: None,
            watched_tail: String::new(),
            started_ms: prodip_core::login::now_secs() * 1000,
            routed_provider: None,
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
        let main_area = match self.dashboard.filter(|dashboard| dashboard.full) {
            Some(dashboard) => self.dashboard_window(dashboard, columns, rows),
            None => self.conversation(columns, rows),
        };
        for line in main_area {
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
            *last = Line::styled(&marker, Style::color(ACCENT).tinted(theme::selected()))
                .tinted(theme::selected());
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
        if let Some(dashboard) = self.dashboard.filter(|dashboard| !dashboard.full) {
            lines.push(rule(columns, BORDER));
            lines.extend(self.dashboard_list(dashboard, columns));
        }
        if let Some(pending) = &self.permission {
            lines.extend(permission_lines(pending, columns));
        }
        lines.extend(self.waiting_session_strip(columns));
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

    /// One line while another session waits for an answer, so it is not missed.
    fn waiting_session_strip(&self, columns: usize) -> Option<Line> {
        let waiting = self
            .other_sessions
            .iter()
            .find(|session| session.state == PeerState::Waiting)?;
        let folder = waiting.project.rsplit('/').next().unwrap_or_default();
        let text = format!(
            " ? {folder} · {} {}   Ctrl+G answers it",
            waiting.title, waiting.detail
        );
        let strip = Line::styled(
            &truncate(&text, columns),
            Style::color(ACCENT).tinted(theme::notice()),
        );
        Some(strip.tinted(theme::notice()))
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
}

/// The open window's rows. Text windows show a title, then their lines
/// from `scroll` on, as many as fit in `room` rows.
fn window_lines(window: &Window, config: &Config, room: usize, columns: usize) -> Vec<Line> {
    let (title, lines, scroll) = match window {
        Window::Picker(picker, _) => return picker.lines(room, columns),
        Window::Settings(panel) => return panel.lines(config),
        Window::Question(dialog) => {
            return dialog
                .lines()
                .iter()
                .flat_map(|line| wrap_line(line, columns, 2))
                .collect();
        }
        Window::KeyEntry { provider, key } => return key_entry_lines(provider, key, columns),
        Window::Text {
            title,
            lines,
            scroll,
        } => (
            format!("{title}  (↑↓ scroll · Esc closes · typing goes to the input)"),
            lines,
            *scroll,
        ),
        Window::Worktree {
            worktree,
            lines,
            scroll,
        } => {
            let title = format!(
                "Changes by the subagent on {}  [m] merge into your files · [d] discard · \
                 Esc keeps the branch",
                worktree.branch
            );
            (title, lines, *scroll)
        }
    };
    let title = Line::styled(&title, Style::color(ACCENT).bold());
    let mut shown = wrap_line(&title, columns, 2);
    let room = room.saturating_sub(shown.len());
    let wrapped = lines.iter().flat_map(|line| wrap_line(line, columns, 2));
    shown.extend(wrapped.skip(scroll).take(room));
    shown
}

fn key_entry_lines(provider: &Provider, key: &str, columns: usize) -> Vec<Line> {
    let dots = "•".repeat(key.chars().count().min(columns.saturating_sub(4)));
    let mut note = format!(
        "Type or paste it. Prodip saves it in credentials.json, readable only by \
         you; ${} works too.",
        provider.key_env
    );
    if provider.id == prodip_core::providers::ANONROUTER {
        note.push_str(" A management key (arm_…) is saved beside it, for the balance.");
    }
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
        Mode::Auto => "auto",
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
pub(super) fn spread(left: &str, right: &str, columns: usize, style: Style) -> Line {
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
