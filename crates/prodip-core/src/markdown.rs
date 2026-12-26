//! Markdown turned into styled, wrapped lines for the terminal. The
//! interface maps each style to colours; nothing here knows about the
//! terminal itself. Only the parts models write are handled: headings,
//! emphasis, inline code, links, fenced code, lists, quotes, rules and pipe
//! tables. Each source line is rendered on its own, so a half-streamed
//! answer, even one with an open code fence, renders as far as it goes.

use std::mem;

use crate::width::{char_width, display_width};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: SpanStyle,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpanStyle {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub kind: SpanKind,
}

/// Inline code and links never nest in each other, so they are one choice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpanKind {
    #[default]
    Plain,
    Code,
    Link,
}

impl SpanStyle {
    #[must_use]
    pub fn is_code(self) -> bool {
        self.kind == SpanKind::Code
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LineKind {
    Text,
    Heading(u8),
    Quote,
    Code { language: Option<String> },
    ListItem,
    Rule,
    Table,
}

/// One screen line. Its spans already hold the bullets, indents and quote
/// bars, so the interface only adds colour.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StyledLine {
    pub kind: LineKind,
    pub spans: Vec<Span>,
}

impl StyledLine {
    /// The line's text without styles, as it is copied.
    #[must_use]
    pub fn text(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }

    fn plain(kind: LineKind, text: String) -> Self {
        Self {
            kind,
            spans: vec![Span {
                text,
                style: SpanStyle::default(),
            }],
        }
    }
}

/// Renders markdown into lines at most `width` columns wide. Code blocks
/// are cut at the width instead of wrapped, so their columns stay aligned.
#[must_use]
pub fn render(markdown: &str, width: usize) -> Vec<StyledLine> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut fence: Option<Fence> = None;
    for line in markdown.lines() {
        match &fence {
            Some(open) if open.is_closed_by(line) => fence = None,
            Some(open) => lines.push(code_line(line, open.language.as_deref(), width)),
            None => {
                fence = Fence::opened_by(line);
                if fence.is_none() {
                    lines.extend(render_line(line, width));
                }
            }
        }
    }
    lines
}

/// An open ```` ``` ```` or `~~~` code block.
struct Fence {
    marker: char,
    language: Option<String>,
}

impl Fence {
    fn opened_by(line: &str) -> Option<Self> {
        let trimmed = line.trim_start();
        let marker = ['`', '~']
            .into_iter()
            .find(|marker| trimmed.starts_with(&marker.to_string().repeat(3)))?;
        let language = trimmed
            .trim_start_matches(marker)
            .split_whitespace()
            .next()
            .map(String::from);
        Some(Self { marker, language })
    }

    fn is_closed_by(&self, line: &str) -> bool {
        let trimmed = line.trim();
        trimmed.len() >= 3 && trimmed.chars().all(|character| character == self.marker)
    }
}

fn code_line(line: &str, language: Option<&str>, width: usize) -> StyledLine {
    StyledLine {
        kind: LineKind::Code {
            language: language.map(String::from),
        },
        spans: vec![Span {
            text: cut_to_width(&untabbed(line), width),
            style: SpanStyle {
                kind: SpanKind::Code,
                ..SpanStyle::default()
            },
        }],
    }
}

/// Tabs become four spaces, because the terminal's tab stops would break
/// the width count.
fn untabbed(line: &str) -> String {
    line.replace('\t', "    ")
}

/// What goes before a block's first line and before its wrapped lines.
struct Indent<'a> {
    first: &'a str,
    rest: &'a str,
}

const NO_INDENT: Indent<'static> = Indent {
    first: "",
    rest: "",
};

const QUOTE_BAR: Indent<'static> = Indent {
    first: "│ ",
    rest: "│ ",
};

const BOLD: SpanStyle = SpanStyle {
    bold: true,
    italic: false,
    strike: false,
    kind: SpanKind::Plain,
};

fn render_line(line: &str, width: usize) -> Vec<StyledLine> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return vec![StyledLine {
            kind: LineKind::Text,
            spans: Vec::new(),
        }];
    }
    if is_rule(trimmed) {
        return vec![StyledLine::plain(LineKind::Rule, "─".repeat(width))];
    }
    if trimmed.starts_with('|') {
        return table_lines(trimmed, width);
    }
    if let Some((level, text)) = heading(trimmed) {
        let spans = inline_spans(text, BOLD);
        return wrapped(&LineKind::Heading(level), &spans, width, &NO_INDENT);
    }
    if let Some(text) = trimmed.strip_prefix('>') {
        let spans = inline_spans(text.trim(), SpanStyle::default());
        return wrapped(&LineKind::Quote, &spans, width, &QUOTE_BAR);
    }
    if let Some((marker, text)) = list_item(line) {
        return list_lines(&marker, text, width);
    }
    let spans = inline_spans(trimmed, SpanStyle::default());
    wrapped(&LineKind::Text, &spans, width, &NO_INDENT)
}

/// A table row. One that fits keeps the spaces that align its columns; a
/// longer one wraps, because a link cut short cannot be opened.
fn table_lines(row: &str, width: usize) -> Vec<StyledLine> {
    let is_separator = row.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '));
    if is_separator {
        return vec![StyledLine::plain(LineKind::Table, cut_to_width(row, width))];
    }
    let spans = inline_spans(row, SpanStyle::default());
    if spans_width(&spans) <= width {
        return vec![StyledLine {
            kind: LineKind::Table,
            spans,
        }];
    }
    wrapped(&LineKind::Table, &spans, width, &NO_INDENT)
}

/// A list item whose wrapped lines line up under its text.
fn list_lines(marker: &str, text: &str, width: usize) -> Vec<StyledLine> {
    let hang = " ".repeat(display_width(marker));
    let indent = Indent {
        first: marker,
        rest: &hang,
    };
    let spans = inline_spans(text, SpanStyle::default());
    wrapped(&LineKind::ListItem, &spans, width, &indent)
}

/// `---`, `***` or `___`, spaces allowed between.
fn is_rule(trimmed: &str) -> bool {
    let marks: Vec<char> = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    marks.len() >= 3
        && ['-', '*', '_']
            .iter()
            .any(|mark| marks.iter().all(|c| c == mark))
}

/// `## Title` gives (2, "Title").
fn heading(trimmed: &str) -> Option<(u8, &str)> {
    let level = trimmed.chars().take_while(|&c| c == '#').count();
    if level == 0 || level > 6 {
        return None;
    }
    let text = &trimmed[level..];
    if !text.is_empty() && !text.starts_with(' ') {
        return None;
    }
    Some((u8::try_from(level).ok()?, text.trim()))
}

/// `  - text` gives ("  • ", "text"); `3. text` gives ("3. ", "text").
fn list_item(line: &str) -> Option<(String, &str)> {
    let text = line.trim_start();
    let indent = &line[..line.len() - text.len()];
    if let Some(rest) = ["- ", "* ", "+ "]
        .iter()
        .find_map(|bullet| text.strip_prefix(bullet))
    {
        return Some((format!("{indent}• "), rest.trim()));
    }
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    let after_number = &text[digits..];
    let rest = after_number
        .strip_prefix(". ")
        .or_else(|| after_number.strip_prefix(") "))?;
    if digits == 0 {
        return None;
    }
    Some((format!("{indent}{}. ", &text[..digits]), rest.trim()))
}

/// The spans wrapped into `kind` lines, each starting with its indent.
fn wrapped(kind: &LineKind, spans: &[Span], width: usize, indent: &Indent) -> Vec<StyledLine> {
    let room = width.saturating_sub(display_width(indent.first)).max(1);
    let mut lines = Vec::new();
    for (index, mut line) in wrap(spans, room).into_iter().enumerate() {
        let prefix = if index == 0 {
            indent.first
        } else {
            indent.rest
        };
        if !prefix.is_empty() {
            line.insert(
                0,
                Span {
                    text: prefix.to_string(),
                    style: SpanStyle::default(),
                },
            );
        }
        lines.push(StyledLine {
            kind: kind.clone(),
            spans: line,
        });
    }
    lines
}

/// Inline markdown to spans: `code`, **bold**, *italic*, ~~strike~~,
/// [text](url) and web addresses on their own. A marker opens only before text, so `2 * 3` stays as it is.
fn inline_spans(text: &str, base: SpanStyle) -> Vec<Span> {
    let mut builder = SpanBuilder {
        spans: Vec::new(),
        text: String::new(),
        style: base,
    };
    let mut rest = text;
    while let Some(character) = rest.chars().next() {
        if let Some((style, length)) = style_change(rest, builder.style) {
            builder.set_style(style);
            rest = &rest[length..];
            continue;
        }
        if !builder.style.is_code()
            && let Some(link) = link_at(rest)
        {
            builder.push_link(&link);
            rest = &rest[link.length..];
            continue;
        }
        if !builder.style.is_code()
            && let Some(address) = bare_address(rest)
        {
            builder.push_address(address);
            rest = &rest[address.len()..];
            continue;
        }
        builder.text.push(character);
        rest = &rest[character.len_utf8()..];
    }
    builder.flush();
    builder.spans
}

struct SpanBuilder {
    spans: Vec<Span>,
    text: String,
    style: SpanStyle,
}

impl SpanBuilder {
    fn flush(&mut self) {
        if !self.text.is_empty() {
            self.spans.push(Span {
                text: mem::take(&mut self.text),
                style: self.style,
            });
        }
    }

    fn set_style(&mut self, style: SpanStyle) {
        self.flush();
        self.style = style;
    }

    fn push_address(&mut self, address: &str) {
        self.flush();
        self.spans.push(Span {
            text: address.to_string(),
            style: SpanStyle {
                kind: SpanKind::Link,
                ..self.style
            },
        });
    }

    /// The link text, then its address in brackets when it differs.
    fn push_link(&mut self, link: &Link) {
        self.flush();
        let style = SpanStyle {
            kind: SpanKind::Link,
            ..self.style
        };
        self.spans.push(Span {
            text: link.text.to_string(),
            style,
        });
        if link.url != link.text {
            self.spans.push(Span {
                text: format!(" ({})", link.url),
                style,
            });
        }
    }
}

#[derive(Clone, Copy)]
enum Marker {
    Code,
    Bold,
    Italic,
    Strike,
}

impl Marker {
    /// The marker `rest` starts with, and its length in bytes.
    fn at(rest: &str) -> Option<(Self, usize)> {
        if rest.starts_with('`') {
            return Some((Self::Code, 1));
        }
        if rest.starts_with("**") {
            return Some((Self::Bold, 2));
        }
        if rest.starts_with("~~") {
            return Some((Self::Strike, 2));
        }
        if rest.starts_with('*') {
            return Some((Self::Italic, 1));
        }
        None
    }

    fn is_on(self, style: SpanStyle) -> bool {
        match self {
            Self::Code => style.is_code(),
            Self::Bold => style.bold,
            Self::Italic => style.italic,
            Self::Strike => style.strike,
        }
    }

    fn switched(self, style: SpanStyle, on: bool) -> SpanStyle {
        let mut switched = style;
        match self {
            Self::Code if on => switched.kind = SpanKind::Code,
            Self::Code => switched.kind = SpanKind::Plain,
            Self::Bold => switched.bold = on,
            Self::Italic => switched.italic = on,
            Self::Strike => switched.strike = on,
        }
        switched
    }
}

/// The style after the marker `rest` starts with, and the marker's length.
/// Inside code only the closing backtick counts.
fn style_change(rest: &str, style: SpanStyle) -> Option<(SpanStyle, usize)> {
    let (marker, length) = Marker::at(rest)?;
    if style.is_code() && !matches!(marker, Marker::Code) {
        return None;
    }
    let opens = !marker.is_on(style);
    let before_text = rest[length..]
        .chars()
        .next()
        .is_some_and(|c| !c.is_whitespace());
    if opens && !before_text {
        return None;
    }
    Some((marker.switched(style, opens), length))
}

struct Link<'a> {
    text: &'a str,
    url: &'a str,
    /// Bytes of `[text](url)` in the source.
    length: usize,
}

fn link_at(rest: &str) -> Option<Link<'_>> {
    let after_bracket = rest.strip_prefix('[')?;
    let (text, after_text) = after_bracket.split_once("](")?;
    let (url, _) = after_text.split_once(')')?;
    if text.contains(['[', ']']) || url.contains(char::is_whitespace) {
        return None;
    }
    Some(Link {
        text,
        url,
        length: text.len() + url.len() + 4,
    })
}

/// The web address `rest` starts with, up to a space, a table's `|` or a
/// marker that closes bold text or code.
fn bare_address(rest: &str) -> Option<&str> {
    if !rest.starts_with("https://") && !rest.starts_with("http://") {
        return None;
    }
    let end = rest
        .find(|c: char| c.is_whitespace() || matches!(c, '|' | '*' | '`'))
        .unwrap_or(rest.len());
    web_address(&rest[..end])
}

/// The `http://` or `https://` address in `word`, without the brackets
/// and punctuation of the sentence around it.
#[must_use]
pub fn web_address(word: &str) -> Option<&str> {
    let start = word.find("https://").or_else(|| word.find("http://"))?;
    let address = word[start..].trim_end_matches(['.', ',', ';', ':', '"', '\'', '>', ']']);
    // A closing bracket belongs to the address only when it opened one too.
    if address.ends_with(')') && !address.contains('(') {
        return Some(&address[..address.len() - 1]);
    }
    Some(address)
}

/// Greedy word wrap. Words longer than the width are broken.
fn wrap(spans: &[Span], width: usize) -> Vec<Vec<Span>> {
    let mut lines = Vec::new();
    let mut line: Vec<Span> = Vec::new();
    let mut used = 0;
    for word in words(spans)
        .into_iter()
        .flat_map(|word| split_long(word, width))
    {
        let word_width = spans_width(&word);
        if used > 0 && used + 1 + word_width > width {
            lines.push(mem::take(&mut line));
            used = 0;
        }
        if used > 0 {
            let space = space_between(&line, &word);
            push_merged(&mut line, space);
            used += 1;
        }
        for span in word {
            push_merged(&mut line, span);
        }
        used += word_width;
    }
    lines.push(line);
    lines
}

/// The spans cut at spaces. A word can hold several styles, as in `**a**,`.
fn words(spans: &[Span]) -> Vec<Vec<Span>> {
    let mut words = Vec::new();
    let mut word: Vec<Span> = Vec::new();
    for span in spans {
        for (index, piece) in span.text.split(' ').enumerate() {
            if index > 0 && !word.is_empty() {
                words.push(mem::take(&mut word));
            }
            if !piece.is_empty() {
                word.push(Span {
                    text: piece.to_string(),
                    style: span.style,
                });
            }
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

fn split_long(word: Vec<Span>, width: usize) -> Vec<Vec<Span>> {
    if spans_width(&word) <= width {
        return vec![word];
    }
    let mut pieces = Vec::new();
    let mut piece: Vec<Span> = Vec::new();
    let mut used = 0;
    for span in word {
        for character in span.text.chars() {
            let character_width = char_width(character);
            if used > 0 && used + character_width > width {
                pieces.push(mem::take(&mut piece));
                used = 0;
            }
            let text = character.to_string();
            push_merged(
                &mut piece,
                Span {
                    text,
                    style: span.style,
                },
            );
            used += character_width;
        }
    }
    pieces.push(piece);
    pieces
}

/// A space keeps the style around it only when both sides share it, so a
/// code background does not run into the next word.
fn space_between(before: &[Span], after: &[Span]) -> Span {
    let before_style = before.last().map(|span| span.style);
    let after_style = after.first().map(|span| span.style);
    let style = match (before_style, after_style) {
        (Some(left), Some(right)) if left == right => left,
        _ => SpanStyle::default(),
    };
    Span {
        text: " ".to_string(),
        style,
    }
}

fn push_merged(line: &mut Vec<Span>, span: Span) {
    if let Some(last) = line.last_mut()
        && last.style == span.style
    {
        last.text.push_str(&span.text);
        return;
    }
    line.push(span);
}

fn spans_width(spans: &[Span]) -> usize {
    spans.iter().map(|span| display_width(&span.text)).sum()
}

fn cut_to_width(text: &str, width: usize) -> String {
    let mut cut = String::new();
    let mut used = 0;
    for character in text.chars() {
        used += char_width(character);
        if used > width {
            break;
        }
        cut.push(character);
    }
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(lines: &[StyledLine]) -> Vec<String> {
        lines.iter().map(StyledLine::text).collect()
    }

    fn styled(text: &str, style: SpanStyle) -> Span {
        Span {
            text: text.to_string(),
            style,
        }
    }

    #[test]
    fn inline_styles_become_spans() {
        let bold = SpanStyle {
            bold: true,
            ..SpanStyle::default()
        };
        let code = SpanStyle {
            kind: SpanKind::Code,
            ..SpanStyle::default()
        };
        let lines = render("a **b** `c d` 2 * 3", 80);
        assert_eq!(
            lines[0].spans,
            [
                styled("a ", SpanStyle::default()),
                styled("b", bold),
                styled(" ", SpanStyle::default()),
                styled("c d", code),
                styled(" 2 * 3", SpanStyle::default()),
            ]
        );
    }

    #[test]
    fn links_show_their_text_then_the_address() {
        let lines = render("see [docs](https://docs.rs) now", 80);
        assert_eq!(lines[0].text(), "see docs (https://docs.rs) now");
        assert_eq!(lines[0].spans[1].style.kind, SpanKind::Link);
    }

    #[test]
    fn addresses_on_their_own_are_links_without_the_punctuation_around_them() {
        let text = "see https://a.io/x_y, (https://b.io) **https://c.io** `https://d.io`";
        let lines = render(text, 80);
        let addresses: Vec<&str> = lines[0]
            .spans
            .iter()
            .filter(|span| span.style.kind == SpanKind::Link)
            .map(|span| span.text.as_str())
            .collect();
        assert_eq!(
            addresses,
            ["https://a.io/x_y", "https://b.io", "https://c.io"]
        );
        assert_eq!(
            lines[0].text(),
            "see https://a.io/x_y, (https://b.io) https://c.io https://d.io"
        );
    }

    #[test]
    fn headings_quotes_rules_and_tables() {
        let lines = render("## Plan\n> careful\n---\n| a | b |", 10);
        let kinds: Vec<LineKind> = lines.iter().map(|line| line.kind.clone()).collect();
        assert_eq!(
            kinds,
            [
                LineKind::Heading(2),
                LineKind::Quote,
                LineKind::Rule,
                LineKind::Table
            ]
        );
        assert_eq!(
            texts(&lines),
            ["Plan", "│ careful", "──────────", "| a | b |"]
        );
        assert!(lines[0].spans[0].style.bold);
    }

    #[test]
    fn table_rows_show_links_and_wrap_instead_of_losing_them() {
        let table = "| a    | b |\n|------|---|\n| [docs](https://docs.rs) | free |";
        let lines = render(table, 20);
        assert_eq!(
            texts(&lines),
            [
                "| a    | b |",
                "|------|---|",
                "| docs",
                "(https://docs.rs) |",
                "free |"
            ]
        );
        assert_eq!(lines[2].spans[1].style.kind, SpanKind::Link);
        assert_eq!(lines[3].spans[0].style.kind, SpanKind::Link);
    }

    #[test]
    fn list_items_wrap_with_a_hanging_indent() {
        let lines = render("- one two three\n12. four five", 10);
        assert_eq!(
            texts(&lines),
            ["• one two", "  three", "12. four", "    five"]
        );
        assert!(lines.iter().all(|line| line.kind == LineKind::ListItem));
    }

    #[test]
    fn code_blocks_are_cut_not_wrapped_even_while_streaming() {
        let lines = render("```rust\nlet long_name = 1;\n\tx", 8);
        assert_eq!(texts(&lines), ["let long", "    x"]);
        let rust = LineKind::Code {
            language: Some("rust".to_string()),
        };
        assert_eq!(lines[0].kind, rust);
        let closed = render("```\n**a**\n```\n**b**", 80);
        assert_eq!(texts(&closed), ["**a**", "b"]);
    }

    #[test]
    fn wide_characters_and_long_words_wrap_by_columns() {
        assert_eq!(texts(&render("你好世界", 5)), ["你好", "世界"]);
        assert_eq!(texts(&render("abcdefgh", 3)), ["abc", "def", "gh"]);
    }
}
