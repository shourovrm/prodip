//! What the screen shows: the scrollback lines printed so far and the live
//! block below them (streaming text, a permission question, the status line
//! and the input box).

use std::fmt::Write as _;
use std::io;
use std::time::Instant;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use prodip_core::agent::{Approval, Event};
use prodip_core::config::Mode;
use prodip_core::message::{Part, ToolCall};
use prodip_core::tool::{Request, ToolOutput};
use tokio::sync::oneshot;

use super::editor::Editor;
use super::picture::{self, Protocol};
use super::screen::{Block, Screen, wrap};
use super::transcript;

const INPUT_PROMPT: &str = "› ";
const SPINNER: [char; 4] = ['◐', '◓', '◑', '◒'];

pub struct PendingPermission {
    pub call: ToolCall,
    pub request: Request,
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
    /// The streamed line that has not ended yet.
    partial: String,
}

impl Ui {
    pub fn new(width: u16, mode: Mode, model: String, prompt_tokens: u64) -> Self {
        Self {
            screen: Screen::new(),
            editor: Editor::default(),
            width,
            mode,
            model,
            prompt_tokens,
            tokens_estimated: true,
            total_cost: 0.0,
            working_since: None,
            permission: None,
            picture: picture::detect(),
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
            Event::PermissionNeeded {
                call,
                request,
                reply,
            } => {
                self.flush_partial()?;
                self.permission = Some(PendingPermission {
                    call,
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
        lines.push(self.status_line());
        let (input_rows, (cursor_row, cursor_column)) = self.input_rows(width);
        let input_start = u16::try_from(lines.len()).unwrap_or(u16::MAX);
        lines.extend(input_rows);
        Block {
            lines,
            cursor: (input_start + cursor_row, cursor_column),
        }
    }

    fn status_line(&self) -> String {
        let mut status = String::new();
        if let Some(since) = self.working_since {
            let seconds = since.elapsed().as_secs();
            let frame = SPINNER
                [usize::try_from(since.elapsed().as_millis() / 150).unwrap_or(0) % SPINNER.len()];
            let _ = write!(status, "{frame} working {seconds}s · Esc to stop · ");
        }
        let estimate = if self.tokens_estimated { "~" } else { "" };
        let _ = write!(
            status,
            "{} · {} · {estimate}{} tokens · ${:.4}",
            self.model,
            mode_name(self.mode),
            self.prompt_tokens,
            self.total_cost
        );
        transcript::dim(&status)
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
    let lead_width = INPUT_PROMPT.chars().count();
    let inner = width.saturating_sub(lead_width).max(1);
    let mut rows = Vec::new();
    let mut cursor = (0, 0);
    for (line_index, line) in text.split('\n').enumerate() {
        if line_index == cursor_line {
            cursor = (
                rows.len() + cursor_column / inner,
                lead_width + cursor_column % inner,
            );
        }
        for chunk in wrap(line, inner) {
            let lead = if rows.is_empty() { INPUT_PROMPT } else { "  " };
            rows.push(format!("{lead}{chunk}"));
        }
    }
    let to_u16 = |value: usize| u16::try_from(value).unwrap_or(u16::MAX);
    (rows, (to_u16(cursor.0), to_u16(cursor.1)))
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
    lines.push(format!(
        "  [y] yes   [a] yes for this session   [n] no   ({})",
        pending.call.name
    ));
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
