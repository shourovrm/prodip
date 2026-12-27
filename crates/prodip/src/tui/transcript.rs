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

/// Rows of a tool result shown until it is expanded; the model sees all of it.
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
    /// Whether a tool call shows its whole command and output.
    expanded: bool,
    /// The lines, with the width and theme generation they were made for.
    rendered: Option<((usize, u32), Vec<Line>)>,
}

#[derive(Default)]
pub struct Transcript {
    entries: Vec<Entry>,
    pub show_thinking: bool,
    /// What Ctrl+O last chose; new tool calls start this way.
    expand_tools: bool,
    /// The entry each line of the last visible window came from; None for
    /// the blank line after each entry.
    shown: Vec<Option<usize>>,
}

impl Transcript {
    pub fn push(&mut self, item: Item) {
        self.entries.push(Entry {
            item,
            expanded: self.expand_tools,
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
            ..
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
            ..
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

    /// Expands every tool call, or cuts them all to previews again.
    pub fn toggle_all_tools(&mut self) {
        self.expand_tools = !self.expand_tools;
        for entry in &mut self.entries {
            if matches!(entry.item, Item::Tool { .. }) {
                entry.expanded = self.expand_tools;
                entry.rendered = None;
            }
        }
    }

    /// Expands or collapses the tool call on `row` of the last visible
    /// window, when it has more to show. Takes and returns how many lines the
    /// window is scrolled up, so that the call's first line stays in place.
    pub fn toggle_tool_at(&mut self, row: usize, width: usize, from_bottom: usize) -> usize {
        let Some(&Some(index)) = self.shown.get(row) else {
            return from_bottom;
        };
        let starts_above_window = self.shown.first() == Some(&Some(index));
        let entry = &mut self.entries[index];
        let Item::Tool { call, output } = &entry.item else {
            return from_bottom;
        };
        if !has_more(call, output.as_ref(), width) {
            return from_bottom;
        }
        let before = tool_lines(call, output.as_ref(), width, entry.expanded).len();
        entry.expanded = !entry.expanded;
        let after = tool_lines(call, output.as_ref(), width, entry.expanded).len();
        entry.rendered = None;
        // Its first line is out of sight, so what follows it stays in place.
        if starts_above_window {
            return from_bottom;
        }
        (from_bottom + after).saturating_sub(before)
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
                let lines = render(&entry.item, width, self.show_thinking, entry.expanded);
                entry.rendered = Some((made_for, lines));
            }
            total += entry
                .rendered
                .as_ref()
                .map_or(0, |(_, lines)| lines.len() + 1);
        }
        let end = total - from_bottom.min(total.saturating_sub(height));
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
            let rendered = render(&entry.item, width, false, false);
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
}

fn render(item: &Item, width: usize, show_thinking: bool, expanded: bool) -> Vec<Line> {
    match item {
        Item::Lines(lines) => lines
            .iter()
            .flat_map(|line| wrap_line(line, width, 0))
            .collect(),
        Item::User(text) => user_lines(text, width),
        Item::Assistant(text) => answer_lines(text, width),
        Item::Thinking(text) => thinking_lines(text, width, show_thinking),
        Item::Tool { call, output } => tool_lines(call, output.as_ref(), width, expanded),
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

/// `● bash  git status`, then a preview of the result or the diff; expanded,
/// the whole command and all of the output.
fn tool_lines(
    call: &ToolCall,
    output: Option<&ToolOutput>,
    width: usize,
    expanded: bool,
) -> Vec<Line> {
    let expanded = expanded && has_more(call, output, width);
    let argument = if expanded {
        main_argument(&call.arguments)
    } else {
        call_summary(&call.arguments)
    };
    let mut argument_lines = argument.lines();
    let mut head = Line::default();
    head.push("● ", Style::color(ACCENT));
    head.push(&call.name, Style::default().bold());
    head.push(
        &format!("  {}", argument_lines.next().unwrap_or_default()),
        Style::color(DIM),
    );
    let mut lines = wrap_line(&head, width, 2);
    for text_line in argument_lines {
        let line = Line::styled(&format!("  {text_line}"), Style::color(DIM));
        lines.extend(wrap_line(&line, width, 2));
    }

    let (output_lines, preview) = output.map_or_else(Default::default, |output| {
        (output_lines(output, width), preview_lines(output))
    });
    if expanded {
        lines.extend(output_lines);
        lines.push(Line::styled("    click to collapse", Style::color(DIM)));
        return lines;
    }
    let hidden = output_lines.len().saturating_sub(preview);
    lines.extend(output_lines.into_iter().take(preview));
    if hidden > 0 {
        let note = format!("    … {hidden} more lines · click to expand");
        lines.push(Line::styled(&note, Style::color(DIM)));
    }
    lines
}

/// Whether the preview leaves out part of the command or the output.
fn has_more(call: &ToolCall, output: Option<&ToolOutput>, width: usize) -> bool {
    main_argument(&call.arguments) != call_summary(&call.arguments)
        || output.is_some_and(|output| output_lines(output, width).len() > preview_lines(output))
}

/// The diff to show instead of the text; an error shows its text.
fn shown_diff(output: &ToolOutput) -> Option<&str> {
    output.diff.as_deref().filter(|_| !output.is_error)
}

fn preview_lines(output: &ToolOutput) -> usize {
    if shown_diff(output).is_some() {
        DIFF_PREVIEW_LINES
    } else {
        RESULT_PREVIEW_LINES
    }
}

/// All of a tool's diff or text, long lines wrapped.
fn output_lines(output: &ToolOutput, width: usize) -> Vec<Line> {
    if let Some(diff) = shown_diff(output) {
        return diff::lines(diff, width);
    }
    let style = Style::color(if output.is_error { ERROR } else { DIM });
    let mut lines = Vec::new();
    for (index, text_line) in output.text.lines().enumerate() {
        let lead = if index == 0 { "  ⎿ " } else { "    " };
        let text_line = text_line.replace('\t', "    ");
        let line = Line::styled(&format!("{lead}{text_line}"), style);
        lines.extend(wrap_line(&line, width, 4));
    }
    lines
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

/// The start of the argument a reader most wants to see, on one line.
pub fn call_summary(arguments: &str) -> String {
    let argument = main_argument(arguments);
    truncate(argument.lines().next().unwrap_or_default(), 100)
}

/// The command, path, query or task; all arguments when there is none.
fn main_argument(arguments: &str) -> String {
    let parsed: Value = serde_json::from_str(arguments).unwrap_or_default();
    for key in ["command", "path", "url", "query", "task", "prompt", "name"] {
        if let Some(value) = parsed.get(key).and_then(Value::as_str) {
            return value.to_string();
        }
    }
    arguments.to_string()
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
        let lines = tool_lines(&call, Some(&ToolOutput::text("1\n2\n3\n4\n5")), 40, false);
        assert_eq!(lines.len(), 5);
        assert!(lines[4].text().contains("2 more lines"));
    }

    fn finished_call(command: &str, output: &str) -> Item {
        Item::Tool {
            call: ToolCall {
                id: "c".into(),
                name: "bash".into(),
                arguments: serde_json::json!({ "command": command }).to_string(),
            },
            output: Some(ToolOutput::text(output)),
        }
    }

    #[test]
    fn a_click_expands_a_cut_tool_call_in_place_and_a_second_one_collapses_it() {
        let mut transcript = Transcript::default();
        transcript.push(Item::User("go".into()));
        transcript.push(finished_call("seq 5", "1\n2\n3\n4\n5"));
        let (collapsed, _) = transcript.visible(40, 0, 8);
        assert_eq!(collapsed[2].text(), "● bash  seq 5");

        assert_eq!(transcript.toggle_tool_at(0, 40, 0), 0);
        let scroll = transcript.toggle_tool_at(3, 40, 0);
        let (expanded, total) = transcript.visible(40, scroll, 8);
        assert_eq!(total, 10);
        assert_eq!(expanded[2].text(), "● bash  seq 5");
        assert_eq!(expanded[7].text(), "    5");

        let scroll = transcript.toggle_tool_at(3, 40, scroll);
        assert_eq!(scroll, 0);
        assert_eq!(
            texts(&transcript.visible(40, scroll, 8).0),
            texts(&collapsed)
        );
    }

    #[test]
    fn a_tool_call_shown_whole_does_not_expand() {
        let mut transcript = Transcript::default();
        transcript.push(finished_call("seq 2", "1\n2"));
        let (before, _) = transcript.visible(40, 0, 20);
        transcript.toggle_tool_at(0, 40, 0);
        transcript.toggle_all_tools();
        assert_eq!(texts(&transcript.visible(40, 0, 20).0), texts(&before));
    }

    #[test]
    fn expanding_all_shows_whole_commands_and_applies_to_later_calls() {
        let mut transcript = Transcript::default();
        transcript.toggle_all_tools();
        transcript.push(finished_call("cd src\nls", "a"));
        assert_eq!(
            texts(&transcript.visible(40, 0, 20).0),
            [
                "● bash  cd src",
                "  ls",
                "  ⎿ a",
                "    click to collapse",
                ""
            ]
        );
    }
}
