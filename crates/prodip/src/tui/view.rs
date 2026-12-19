//! What the screen shows: the scrollback lines printed so far and the live
//! block below them (streaming text, a permission question, the status line
//! and the input box).

use std::io;
use std::time::Instant;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use prodip_core::account::Account;
use prodip_core::agent::{Approval, Event};
use prodip_core::config::{Config, Mode, StatusItem};
use prodip_core::message::Part;
use prodip_core::permissions::{self, Suggestion};
use prodip_core::tool::{Request, ToolOutput};
use tokio::sync::oneshot;

use super::editor::Editor;
use super::picture::{self, Protocol};
use super::screen::{Block, Screen, display_width, wrap};
use super::settings::Panel;
use super::transcript;

const INPUT_PROMPT: &str = "› ";
const SPINNER: [char; 4] = ['◐', '◓', '◑', '◒'];

pub struct PendingPermission {
    pub request: Request,
    pub suggestion: Option<Suggestion>,
    pub reply: oneshot::Sender<Approval>,
}

pub struct Ui {
    pub screen: Screen,
    pub editor: Editor,
    pub width: u16,
    pub mode: Mode,
    pub model: String,
    pub prompt_tokens: u64,
    /// True until the first answer reports the real prompt size.
    pub tokens_estimated: bool,
    pub total_cost: f64,
    pub working_since: Option<Instant>,
    pub permission: Option<PendingPermission>,
    pub picture: Option<Protocol>,
    /// Messages typed during a run, sent together when it ends.
    pub queued: Vec<(String, Vec<Part>)>,
    /// A copy of the agent's config, for the status line and `/config`.
    pub config: Config,
    pub account: Option<Account>,
    pub context_window: Option<u64>,
    /// The `/config` panel, shown in place of the input box while open.
    pub settings: Option<Panel>,
    /// The streamed line that has not ended yet.
    partial: String,
}

impl Ui {
    pub fn new(width: u16, config: &Config, model: String, prompt_tokens: u64) -> Self {
        Self {
            screen: Screen::new(),
            editor: Editor::default(),
            width,
            mode: config.permissions.mode,
            model,
            prompt_tokens,
            tokens_estimated: true,
            total_cost: 0.0,
            working_since: None,
            permission: None,
            picture: picture::detect(),
            queued: Vec::new(),
            config: config.clone(),
            account: None,
            context_window: config.compact.context_window,
            settings: None,
            partial: String::new(),
        }
    }

    /// Prints finished lines into the scrollback.
    pub fn print(&mut self, lines: &[String]) -> io::Result<()> {
        let block = self.block();
        self.screen.print_above(lines, &block)
    }

    pub fn redraw(&mut self) -> io::Result<()> {
        let block = self.block();
        self.screen.redraw(&block)
    }

    pub fn on_event(&mut self, event: Event) -> io::Result<()> {
        match event {
            Event::Text(text) => self.add_text(&text),
            Event::Reasoning(_) => self.redraw(),
            Event::ToolStarted(call) => {
                self.flush_partial()?;
                self.print(&[transcript::tool_call(&call)])
            }
            Event::ToolFinished { output, .. } => {
                self.print(&transcript::tool_result(&output))?;
                self.show_picture(&output)
            }
            Event::PermissionNeeded { request, reply, .. } => {
                self.flush_partial()?;
                self.permission = Some(PendingPermission {
                    suggestion: permissions::suggestion(&request),
                    request,
                    reply,
                });
                self.redraw()
            }
            Event::Usage(usage) => {
                self.prompt_tokens = usage.prompt_tokens;
                self.tokens_estimated = false;
                self.total_cost += usage.cost;
                self.redraw()
            }
            Event::Compacted(usage) => {
                self.total_cost += usage.cost;
                self.prompt_tokens = 0;
                self.print(&[transcript::notice(
                    "Compacted the conversation into a summary.",
                )])
            }
            Event::Notice(text) => self.print(&[transcript::notice(&text)]),
        }
    }

    pub fn answer_permission(&mut self, approval: Approval) -> io::Result<()> {
        if let Some(pending) = self.permission.take() {
            // The run may already be gone (Esc), and then nobody listens.
            let _ = pending.reply.send(approval);
        }
        self.redraw()
    }

    /// Prints the streamed line that has not ended, so nothing is lost.
    pub fn flush_partial(&mut self) -> io::Result<()> {
        if self.partial.is_empty() {
            return Ok(());
        }
        let line = std::mem::take(&mut self.partial);
        self.print(&[line])
    }

    fn add_text(&mut self, text: &str) -> io::Result<()> {
        self.partial.push_str(text);
        let Some(last_newline) = self.partial.rfind('\n') else {
            return self.redraw();
        };
        let rest = self.partial.split_off(last_newline + 1);
        let finished: Vec<String> = self
            .partial
            .trim_end_matches('\n')
            .split('\n')
            .map(str::to_string)
            .collect();
        self.partial = rest;
        self.print(&finished)
    }

    fn show_picture(&mut self, output: &ToolOutput) -> io::Result<()> {
        let Some(protocol) = self.picture else {
            return Ok(());
        };
        let Some(png) = picture_of(output) else {
            return Ok(());
        };
        let columns = (self.width / 2).min(60);
        let sequence = picture::png_sequence(protocol, &png, columns);
        let block = self.block();
        self.screen.print_raw_above(&sequence, &block)
    }

    fn block(&self) -> Block {
        let width = usize::from(self.width.max(10));
        let mut lines = Vec::new();
        if !self.partial.is_empty() {
            lines.extend(wrap(&self.partial, width));
        }
        if let Some(pending) = &self.permission {
            lines.extend(permission_lines(pending, width));
        }
        for (text, _) in &self.queued {
            let first_line = text.lines().next().unwrap_or_default();
            lines.push(transcript::dim(&format!("↳ queued: {first_line}")));
        }
        lines.push(self.status_line());
        if let Some(panel) = &self.settings {
            lines.extend(panel.lines(&self.config));
        }
        let (input_rows, (cursor_row, cursor_column)) = self.input_rows(width);
        let input_start = u16::try_from(lines.len()).unwrap_or(u16::MAX);
        lines.extend(input_rows);
        Block {
            lines,
            cursor: (input_start + cursor_row, cursor_column),
        }
    }

    fn status_line(&self) -> String {
        let mut parts = Vec::new();
        if let Some(since) = self.working_since {
            let seconds = since.elapsed().as_secs();
            let frame = SPINNER
                [usize::try_from(since.elapsed().as_millis() / 150).unwrap_or(0) % SPINNER.len()];
            parts.push(format!(
                "{frame} working {seconds}s · Esc to stop · Ctrl+Enter sends now"
            ));
        }
        for item in &self.config.statusline.show {
            parts.extend(self.status_item(*item));
        }
        transcript::dim(&parts.join(" · "))
    }

    fn status_item(&self, item: StatusItem) -> Option<String> {
        match item {
            StatusItem::Model => Some(self.model.clone()),
            StatusItem::Mode => Some(mode_name(self.mode).to_string()),
            StatusItem::Context => Some(self.context_text()),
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
        }
    }

    /// The share of the context window, or the token count while the window
    /// is unknown. `~` marks an estimate made before the first answer.
    fn context_text(&self) -> String {
        let estimate = if self.tokens_estimated { "~" } else { "" };
        match self.context_window.filter(|window| *window > 0) {
            Some(window) => format!("ctx {estimate}{}%", self.prompt_tokens * 100 / window),
            None => format!("{estimate}{} tokens", self.prompt_tokens),
        }
    }

    fn input_rows(&self, width: usize) -> (Vec<String>, (u16, u16)) {
        input_rows(self.editor.text(), self.editor.cursor_position(), width)
    }
}

/// The input box rows and the cursor inside them as (row, column).
fn input_rows(
    text: &str,
    (cursor_line, cursor_column): (usize, usize),
    width: usize,
) -> (Vec<String>, (u16, u16)) {
    let lead_width = display_width(INPUT_PROMPT);
    let inner = width.saturating_sub(lead_width).max(2);
    let mut rows = Vec::new();
    let mut cursor = (0, 0);
    for (line_index, line) in text.split('\n').enumerate() {
        if line_index == cursor_line {
            let before: String = line.chars().take(cursor_column).collect();
            cursor = cursor_in(&wrap(&before, inner), rows.len(), inner, lead_width);
        }
        for chunk in wrap(line, inner) {
            let lead = if rows.is_empty() { INPUT_PROMPT } else { "  " };
            rows.push(format!("{lead}{chunk}"));
        }
    }
    let to_u16 = |value: usize| u16::try_from(value).unwrap_or(u16::MAX);
    (rows, (to_u16(cursor.0), to_u16(cursor.1)))
}

/// Where the cursor goes after the text before it, wrapped into rows that
/// start at `first_row`. A full last row puts it at the start of the next.
fn cursor_in(
    rows_before: &[String],
    first_row: usize,
    inner: usize,
    lead_width: usize,
) -> (usize, usize) {
    let last_row = rows_before.len().saturating_sub(1);
    let used = rows_before.last().map_or(0, |row| display_width(row));
    if used >= inner {
        return (first_row + last_row + 1, lead_width);
    }
    (first_row + last_row, lead_width + used)
}

pub fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Default => "ask before changes",
        Mode::AcceptEdits => "accept edits",
        Mode::Plan => "plan (read-only)",
        Mode::Bypass => "bypass permissions",
    }
}

fn permission_lines(pending: &PendingPermission, width: usize) -> Vec<String> {
    let question = format!(
        "Allow {}: {} ?",
        pending.request.tool, pending.request.subject
    );
    let mut lines: Vec<String> = wrap(&question, width)
        .into_iter()
        .map(|line| transcript::notice(&line))
        .collect();
    lines.push("  [1/y] Yes".to_string());
    if let Some(suggestion) = &pending.suggestion {
        let offer = if suggestion.keep {
            format!(
                "Yes, and don't ask again for {} in this project",
                suggestion.rule
            )
        } else {
            "Yes, and allow all edits in this project for the session".to_string()
        };
        lines.push(format!("  [2/a] {offer}"));
    }
    lines.push("  [3/n] No, and tell Prodip what to do instead".to_string());
    lines
}

/// A picture to show for a tool result: one the tool attached, or an image
/// file named in its text, such as the file a media tool saved.
fn picture_of(output: &ToolOutput) -> Option<Vec<u8>> {
    if let Some(Part::Image { data, .. }) = output.images.first() {
        let bytes = STANDARD.decode(data).ok()?;
        return png_bytes(&bytes);
    }
    let path = output
        .text
        .split_whitespace()
        .map(|word| std::path::Path::new(word.trim_end_matches(['.', ','])))
        .find(|path| {
            path.is_absolute() && prodip_core::images::is_image_path(path) && path.exists()
        })?;
    picture::file_as_png(path).ok()
}

fn png_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.starts_with(b"\x89PNG") {
        return Some(bytes.to_vec());
    }
    let picture = image::load_from_memory(bytes).ok()?;
    let mut png = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}
