//! The conversation as the window shows it: prompts, answers, thinking, tool
//! calls with their results or diffs, and notices. Each item is rendered to
//! styled lines for the current width and kept until it changes, because
//! the window is redrawn many times a second while an answer streams.

use crossterm::style::Attribute;
use prodip_core::highlight::Highlighter;
use prodip_core::markdown::{self, LineKind, SpanKind, SpanStyle, StyledLine};
use prodip_core::message::ToolCall;
use prodip_core::tool::ToolOutput;
use serde_json::Value;

use super::diff;
use super::text::{
    ACCENT, BORDER, CLAY, DIM, ERROR, Line, PicturePlace, Style, code_spans, display_width,
    truncate, wrap_line,
};
use super::theme;

/// Lines of a tool result shown under its call; the model sees all of it.
const RESULT_PREVIEW_LINES: usize = 3;
const DIFF_PREVIEW_LINES: usize = 12;

pub enum Item {
    /// Ready-made lines: the banner and the output of slash commands.
    Lines(Vec<Line>),
    User(String),
    Assistant(String),
    Thinking(String),
    Tool {
        call: ToolCall,
        output: Option<ToolOutput>,
    },
    Notice(String),
    Error(String),
    Picture(PicturePlace),
    /// A subagent's block; its work is in `Ui::subagents`.
    Subagent {
        id: String,
        name: String,
        task: String,
        status: String,
    },
}

struct Entry {
    item: Item,
    /// The lines, with the width and theme generation they were made for.
    rendered: Option<((usize, u32), Vec<Line>)>,
}

#[derive(Default)]
pub struct Transcript {
    entries: Vec<Entry>,
    pub show_thinking: bool,
    /// The entry each line of the last visible window came from; None for
    /// the blank line after each entry.
    shown: Vec<Option<usize>>,
}

impl Transcript {
    pub fn push(&mut self, item: Item) {
        self.entries.push(Entry {
            item,
            rendered: None,
        });
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Adds streamed answer text to the answer being written, or starts one.
    pub fn add_text(&mut self, text: &str) {
        if let Some(Entry {
            item: Item::Assistant(answer),
            rendered,
        }) = self.entries.last_mut()
        {
            answer.push_str(text);
            *rendered = None;
            return;
        }
        self.push(Item::Assistant(text.to_string()));
    }

    pub fn add_thinking(&mut self, text: &str) {
        if let Some(Entry {
            item: Item::Thinking(thought),
            rendered,
        }) = self.entries.last_mut()
        {
            thought.push_str(text);
            *rendered = None;
            return;
        }
        self.push(Item::Thinking(text.to_string()));
    }

    /// Puts a tool's result under its call.
    pub fn finish_tool(&mut self, call_id: &str, result: ToolOutput) {
        for entry in self.entries.iter_mut().rev() {
            if let Item::Tool { call, output } = &mut entry.item
                && call.id == call_id
            {
                *output = Some(result);
                entry.rendered = None;
                return;
            }
        }
    }

    pub fn toggle_thinking(&mut self) {
        self.show_thinking = !self.show_thinking;
        for entry in &mut self.entries {
            if matches!(entry.item, Item::Thinking(_)) {
                entry.rendered = None;
            }
        }
    }

    pub fn last_answer(&self) -> Option<&str> {
        self.entries
            .iter()
            .rev()
            .find_map(|entry| match &entry.item {
                Item::Assistant(answer) => Some(answer.as_str()),
                _ => None,
            })
    }

    /// The window of lines that ends `from_bottom` lines above the last one,
    /// at most `height` long, and the total number of lines.
    pub fn visible(
        &mut self,
        width: usize,
        from_bottom: usize,
        height: usize,
    ) -> (Vec<Line>, usize) {
        let mut total = 0;
        let made_for = (width, theme::generation());
        for entry in &mut self.entries {
            if entry
                .rendered
                .as_ref()
                .is_none_or(|(made, _)| *made != made_for)
            {
                entry.rendered = Some((made_for, render(&entry.item, width, self.show_thinking)));
            }
            total += entry
                .rendered
                .as_ref()
                .map_or(0, |(_, lines)| lines.len() + 1);
        }
        let end = total.saturating_sub(from_bottom);
        let start = end.saturating_sub(height);
        // Each item is followed by a blank line.
        let blank = Line::default();
        let all_lines = self.entries.iter().enumerate().flat_map(|(index, entry)| {
            let lines = entry
                .rendered
                .as_ref()
                .map_or(&[][..], |(_, lines)| lines.as_slice());
            let owned = lines.iter().map(move |line| (Some(index), line));
            owned.chain(std::iter::once((None, &blank)))
        });
        let mut window = Vec::new();
        self.shown.clear();
        for (owner, line) in all_lines.skip(start).take(end - start) {
            self.shown.push(owner);
            window.push(line.clone());
        }
        (window, total)
    }

    pub fn set_subagent_status(&mut self, subagent_id: &str, new_status: String) {
        for entry in self.entries.iter_mut().rev() {
            if let Item::Subagent { id, status, .. } = &mut entry.item
                && id == subagent_id
            {
                *status = new_status;
                entry.rendered = None;
                return;
            }
        }
    }

    /// The last lines as plain text, for other sessions to read.
    pub fn tail_text(&self, width: usize, count: usize) -> String {
        let mut lines = Vec::new();
        for entry in self.entries.iter().rev() {
            let rendered = render(&entry.item, width, false);
            lines.extend(rendered.iter().rev().map(Line::text));
            if lines.len() >= count {
                break;
            }
        }
        lines.truncate(count);
        lines.reverse();
        lines.join("\n")
    }

    /// The latest tool call, for saying what a run is doing.
    pub fn last_call(&self) -> Option<&ToolCall> {
        self.entries
            .iter()
            .rev()
            .find_map(|entry| match &entry.item {
                Item::Tool { call, .. } => Some(call),
                _ => None,
            })
    }

    /// The id of the subagent whose block is on `row` of the last visible window.
    pub fn subagent_at(&self, row: usize) -> Option<&str> {
        let index = (*self.shown.get(row)?)?;
        match &self.entries[index].item {
            Item::Subagent { id, .. } => Some(id),
            _ => None,
        }
    }

    /// The full output of the tool call on `row` of the last visible window.
    pub fn details_at(&self, row: usize, width: usize) -> Option<Details> {
        let index = (*self.shown.get(row)?)?;
        details(&self.entries[index].item, width)
    }

    /// The full output of the latest tool call that has one.
    pub fn last_details(&self, width: usize) -> Option<Details> {
        self.entries
            .iter()
            .rev()
            .find_map(|entry| details(&entry.item, width))
    }
}

/// A tool call's title and its whole output, for a window above the input.
pub struct Details {
    pub title: String,
    pub lines: Vec<Line>,
}

fn details(item: &Item, width: usize) -> Option<Details> {
    let Item::Tool {
        call,
        output: Some(output),
    } = item
    else {
        return None;
    };
    let lines = match output.diff.as_ref().filter(|_| !output.is_error) {
        Some(diff) => diff::lines(diff, width),
        None => output
            .text
            .lines()
            .map(|text_line| Line::plain(&text_line.replace('\t', "    ")))
            .collect(),
    };
    Some(Details {
        title: format!("{}  {}", call.name, call_summary(&call.arguments)),
        lines,
    })
}

fn render(item: &Item, width: usize, show_thinking: bool) -> Vec<Line> {
    match item {
        Item::Lines(lines) => lines
            .iter()
            .flat_map(|line| wrap_line(line, width, 0))
            .collect(),
        Item::User(text) => user_lines(text, width),
        Item::Assistant(text) => answer_lines(text, width),
        Item::Thinking(text) => thinking_lines(text, width, show_thinking),
        Item::Tool { call, output } => tool_lines(call, output.as_ref(), width),
        Item::Notice(text) => wrap_line(&Line::styled(text, Style::color(CLAY)), width, 0),
        Item::Error(text) => wrap_line(
            &Line::styled(&format!("error: {text}"), Style::color(ERROR)),
            width,
            0,
        ),
        Item::Picture(place) => picture_lines(*place),
        Item::Subagent {
            name, task, status, ..
        } => subagent_lines(name, task, status, width),
    }
}

/// `◆ general  the task`, then how far it got.
fn subagent_lines(name: &str, task: &str, status: &str, width: usize) -> Vec<Line> {
    let mut head = Line::default();
    head.push("◆ ", Style::color(BORDER));
    head.push(name, Style::default().bold());
    let first_line = task.lines().next().unwrap_or_default();
    let task_room = width.saturating_sub(display_width(name) + 4);
    head.push(
        &format!("  {}", truncate(first_line, task_room)),
        Style::color(DIM),
    );
    let mut lines = vec![head];
    let note = format!("  ⎿ {status} · click or Ctrl+A shows its work");
    lines.extend(wrap_line(&Line::styled(&note, Style::color(DIM)), width, 4));
    lines
}

/// The user's prompt on a tinted band, so it stands apart from answers.
fn user_lines(text: &str, width: usize) -> Vec<Line> {
    let mut lines = Vec::new();
    for (index, text_line) in text.lines().enumerate() {
        let tint = theme::user_message();
        let mut line = Line::default().tinted(tint);
        let lead = if index == 0 { "› " } else { "  " };
        line.push(lead, Style::color(ACCENT).bold().tinted(tint));
        line.push(text_line, Style::default().tinted(tint));
        lines.extend(wrap_line(&line, width, 2));
    }
    lines
}

fn answer_lines(text: &str, width: usize) -> Vec<Line> {
    let mut lines = Vec::new();
    // The open code block's highlighter, which carries comments and strings
    // over its lines; None outside a block or for a language without rules.
    let mut code_block: Option<Option<Highlighter>> = None;
    for (index, styled) in markdown::render(text, width.saturating_sub(2))
        .iter()
        .enumerate()
    {
        let mut line = if let LineKind::Code { language } = &styled.kind {
            let highlighter =
                code_block.get_or_insert_with(|| language.as_deref().and_then(Highlighter::new));
            code_line(styled, highlighter.as_mut())
        } else {
            code_block = None;
            from_markdown(styled)
        };
        let lead = if index == 0 { "● " } else { "  " };
        line.spans
            .insert(0, Line::styled(lead, Style::color(CLAY)).spans.remove(0));
        lines.push(line);
    }
    lines
}

/// A line of a code block, coloured by its language, on the code background.
fn code_line(styled: &StyledLine, highlighter: Option<&mut Highlighter>) -> Line {
    Line {
        spans: code_spans(&styled.text(), highlighter, theme::code()),
        fill: theme::code(),
        picture: None,
    }
}

fn thinking_lines(text: &str, width: usize, show: bool) -> Vec<Line> {
    let style = Style::color(DIM).italic();
    if !show {
        let hint = format!(
            "∴ Thinking · {} characters · Ctrl+T shows it",
            text.chars().count()
        );
        return vec![Line::styled(&hint, style)];
    }
    let mut lines = vec![Line::styled("∴ Thinking", style)];
    for text_line in text.lines() {
        lines.extend(wrap_line(
            &Line::styled(&format!("  {text_line}"), style),
            width,
            2,
        ));
    }
    lines
}

/// `● bash  git status`, then a preview of the result or the diff.
fn tool_lines(call: &ToolCall, output: Option<&ToolOutput>, width: usize) -> Vec<Line> {
    let mut head = Line::default();
    head.push("● ", Style::color(ACCENT));
    head.push(&call.name, Style::default().bold());
    head.push(
        &format!("  {}", call_summary(&call.arguments)),
        Style::color(DIM),
    );
    let mut lines = wrap_line(&head, width, 2);
    let Some(output) = output else {
        return lines;
    };
    if let Some(diff) = output.diff.as_ref().filter(|_| !output.is_error) {
        let diff_lines = diff::lines(diff, width);
        lines.extend(diff_lines.iter().take(DIFF_PREVIEW_LINES).cloned());
        if diff_lines.len() > DIFF_PREVIEW_LINES {
            lines.push(more_lines(diff_lines.len() - DIFF_PREVIEW_LINES));
        }
        return lines;
    }
    lines.extend(result_lines(output, width));
    lines
}

fn result_lines(output: &ToolOutput, width: usize) -> Vec<Line> {
    let style = Style::color(if output.is_error { ERROR } else { DIM });
    let text_lines: Vec<&str> = output.text.lines().collect();
    let mut lines = Vec::new();
    for (index, text_line) in text_lines.iter().take(RESULT_PREVIEW_LINES).enumerate() {
        let lead = if index == 0 { "  ⎿ " } else { "    " };
        let shown = truncate(&text_line.replace('\t', "    "), width.saturating_sub(4));
        lines.push(Line::styled(&format!("{lead}{shown}"), style));
    }
    if text_lines.len() > RESULT_PREVIEW_LINES {
        lines.push(more_lines(text_lines.len() - RESULT_PREVIEW_LINES));
    }
    lines
}

/// The note under a cut block; clicking the block opens all of it.
fn more_lines(count: usize) -> Line {
    let note = format!("    … {count} more lines · click or Ctrl+O shows all");
    Line::styled(&note, Style::color(DIM))
}

fn picture_lines(place: PicturePlace) -> Vec<Line> {
    let mut lines = vec![Line {
        picture: Some(place),
        ..Line::plain(" ")
    }];
    lines.extend((1..place.rows).map(|_| Line::plain(" ")));
    lines
}

/// One rendered Markdown line in the window's colours.
fn from_markdown(styled: &StyledLine) -> Line {
    let (lead, base, fill) = match &styled.kind {
        LineKind::Heading(_) => ("", Style::color(ACCENT).bold(), None),
        LineKind::Quote => ("│ ", Style::color(DIM).italic(), None),
        LineKind::Code { .. } => ("", Style::default().tinted(theme::code()), theme::code()),
        LineKind::Rule => ("", Style::color(DIM), None),
        LineKind::Text | LineKind::ListItem | LineKind::Table => ("", Style::default(), None),
    };
    let mut line = Line {
        fill,
        ..Line::default()
    };
    line.push(lead, Style::color(DIM));
    for span in &styled.spans {
        line.push(&span.text, with_span_style(base, span.style));
    }
    line
}

fn with_span_style(base: Style, span: SpanStyle) -> Style {
    let mut style = base;
    let flags = [
        (span.bold, Attribute::Bold),
        (span.italic, Attribute::Italic),
        (span.strike, Attribute::CrossedOut),
    ];
    for (on, attribute) in flags {
        if on {
            style.attributes.set(attribute);
        }
    }
    match span.kind {
        SpanKind::Code => style.foreground = Some(CLAY),
        SpanKind::Link => {
            style.attributes.set(Attribute::Underlined);
            style.foreground = Some(BORDER);
        }
        SpanKind::Plain => {}
    }
    style
}

/// The argument a reader most wants to see: the command, path, query or task.
pub fn call_summary(arguments: &str) -> String {
    let Ok(parsed) = serde_json::from_str::<Value>(arguments) else {
        return truncate(arguments, 100);
    };
    for key in ["command", "path", "url", "query", "task", "prompt", "name"] {
        if let Some(value) = parsed.get(key).and_then(Value::as_str) {
            return truncate(value.lines().next().unwrap_or_default(), 100);
        }
    }
    truncate(arguments, 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(lines: &[Line]) -> Vec<String> {
        lines.iter().map(Line::text).collect()
    }

    #[test]
    fn the_summary_prefers_the_command() {
        assert_eq!(
            call_summary(r#"{"command":"git status","timeout_secs":5}"#),
            "git status"
        );
        assert_eq!(call_summary("not json"), "not json");
    }

    #[test]
    fn streamed_text_grows_one_answer_and_the_window_ends_at_the_bottom() {
        let mut transcript = Transcript::default();
        transcript.push(Item::User("hi".into()));
        transcript.add_text("Hello ");
        transcript.add_text("there");
        let (window, total) = transcript.visible(40, 0, 2);
        assert_eq!(total, 4);
        assert_eq!(texts(&window), ["● Hello there", ""]);
    }

    #[test]
    fn long_results_are_previewed() {
        let call = ToolCall {
            id: "c".into(),
            name: "bash".into(),
            arguments: "{}".into(),
        };
        let lines = tool_lines(&call, Some(&ToolOutput::text("1\n2\n3\n4\n5")), 40);
        assert_eq!(lines.len(), 5);
        assert!(lines[4].text().contains("2 more lines"));
    }

    #[test]
    fn a_click_on_a_tool_block_finds_its_whole_output() {
        let mut transcript = Transcript::default();
        transcript.push(Item::User("go".into()));
        transcript.push(Item::Tool {
            call: ToolCall {
                id: "c".into(),
                name: "bash".into(),
                arguments: r#"{"command":"seq 5"}"#.into(),
            },
            output: Some(ToolOutput::text("1\n2\n3\n4\n5")),
        });
        transcript.visible(40, 0, 20);
        assert!(transcript.details_at(0, 40).is_none());
        assert!(transcript.details_at(1, 40).is_none());
        let details = transcript.details_at(3, 40).unwrap();
        assert_eq!(details.title, "bash  seq 5");
        assert_eq!(details.lines.len(), 5);
        assert_eq!(transcript.last_details(40).unwrap().lines.len(), 5);
    }
}
