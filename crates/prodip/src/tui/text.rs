//! Styled text for the full-window screen: a line is a list of spans, each
//! with one style. Everything the interface draws is made of these.

use crossterm::style::{Attribute, Attributes, Color};
use prodip_core::highlight::{Highlighter, Token, TokenKind};
pub use prodip_core::width::{char_width, display_width};

pub const ACCENT: Color = rgb(0xff, 0xb7, 0x03);
pub const CLAY: Color = rgb(0xe0, 0xa0, 0x6a);
pub const DIM: Color = rgb(0x8a, 0x8a, 0x8a);
pub const ERROR: Color = rgb(0xe0, 0x5a, 0x4f);
pub const ADDED: Color = rgb(0x8f, 0xd0, 0x7a);
pub const BORDER: Color = rgb(0x9a, 0x7a, 0xd8);
/// Backgrounds: the user's prompts, code blocks, and the selected row.
pub const USER_BACKGROUND: Color = rgb(0x2e, 0x2a, 0x3a);
pub const CODE_BACKGROUND: Color = rgb(0x24, 0x26, 0x30);
pub const SELECTED_BACKGROUND: Color = rgb(0x3a, 0x34, 0x4a);
/// Text on the dark backgrounds above when it has no colour of its own.
pub const TEXT_ON_BACKGROUND: Color = rgb(0xf2, 0xf0, 0xf7);

/// The colour of a piece of code, in the spirit of the One Dark theme.
pub fn token_style(kind: TokenKind) -> Style {
    match kind {
        TokenKind::Plain => Style::default(),
        TokenKind::Keyword => Style::color(rgb(0xc6, 0x78, 0xdd)),
        TokenKind::Type => Style::color(rgb(0xe5, 0xc0, 0x7b)),
        TokenKind::Function => Style::color(rgb(0x61, 0xaf, 0xef)),
        TokenKind::String => Style::color(rgb(0x98, 0xc3, 0x79)),
        TokenKind::Number | TokenKind::Attribute => Style::color(rgb(0xd1, 0x9a, 0x66)),
        TokenKind::Comment => Style::color(rgb(0x7f, 0x84, 0x8e)).italic(),
        TokenKind::Tag => Style::color(rgb(0xe0, 0x6c, 0x75)),
    }
}

/// Code as styled spans on `background`, or plain when there are no rules
/// for its language.
pub fn code_spans(
    text: &str,
    highlighter: Option<&mut Highlighter>,
    background: Option<Color>,
) -> Vec<Span> {
    let tokens = match highlighter {
        Some(highlighter) => highlighter.line(text),
        None => vec![Token {
            kind: TokenKind::Plain,
            text: text.to_string(),
        }],
    };
    tokens
        .into_iter()
        .map(|token| {
            let mut style = token_style(token.kind);
            style.background = background;
            Span {
                text: token.text,
                style,
            }
        })
        .collect()
}

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb { r, g, b }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Style {
    pub foreground: Option<Color>,
    pub background: Option<Color>,
    /// Bold, italic, underline and the like.
    pub attributes: Attributes,
}

impl Style {
    pub const fn color(color: Color) -> Self {
        Self {
            foreground: Some(color),
            background: None,
            attributes: Attributes::none(),
        }
    }

    #[must_use]
    pub fn with(mut self, attribute: Attribute) -> Self {
        self.attributes.set(attribute);
        self
    }

    #[must_use]
    pub fn bold(self) -> Self {
        self.with(Attribute::Bold)
    }

    #[must_use]
    pub fn italic(self) -> Self {
        self.with(Attribute::Italic)
    }

    #[must_use]
    pub const fn on(mut self, background: Color) -> Self {
        self.background = Some(background);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    pub spans: Vec<Span>,
    /// The background of the rest of the row, so a block reads as a block.
    pub fill: Option<Color>,
    /// A picture whose top-left corner is at the start of this row.
    pub picture: Option<PicturePlace>,
}

/// Where a picture already sent to the terminal is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PicturePlace {
    pub id: u32,
    pub columns: u16,
    pub rows: u16,
}

impl Line {
    pub fn plain(text: &str) -> Self {
        Self::styled(text, Style::default())
    }

    pub fn styled(text: &str, style: Style) -> Self {
        let mut line = Self::default();
        line.push(text, style);
        line
    }

    pub fn push(&mut self, text: &str, style: Style) {
        if !text.is_empty() {
            self.spans.push(Span {
                text: text.to_string(),
                style,
            });
        }
    }

    #[must_use]
    pub fn filled(mut self, background: Color) -> Self {
        self.fill = Some(background);
        self
    }

    pub fn text(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }
}

/// Splits a line into rows of at most `width` columns. Rows after the first
/// start with `indent` spaces, for hanging indents.
pub fn wrap_line(line: &Line, width: usize, indent: usize) -> Vec<Line> {
    let width = width.max(indent + 2);
    let mut rows = Vec::new();
    let mut row = Line {
        fill: line.fill,
        ..Line::default()
    };
    let mut used = 0;
    for span in &line.spans {
        let mut piece = String::new();
        for character in span.text.chars() {
            let columns = char_width(character);
            if used + columns > width {
                row.push(&std::mem::take(&mut piece), span.style);
                rows.push(std::mem::replace(&mut row, continuation(line, indent)));
                used = indent;
            }
            piece.push(character);
            used += columns;
        }
        row.push(&piece, span.style);
    }
    rows.push(row);
    rows
}

fn continuation(line: &Line, indent: usize) -> Line {
    let mut row = Line {
        fill: line.fill,
        ..Line::default()
    };
    row.push(&" ".repeat(indent), Style::default());
    row
}

/// Splits plain text into rows of at most `width` columns.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    wrap_line(&Line::plain(text), width, 0)
        .iter()
        .map(Line::text)
        .collect()
}

/// Text cut to `limit` columns, with an ellipsis when cut.
pub fn truncate(text: &str, limit: usize) -> String {
    if display_width(text) <= limit {
        return text.to_string();
    }
    let mut kept = String::new();
    let mut used = 0;
    for character in text.chars() {
        let columns = char_width(character);
        if used + columns + 1 > limit {
            break;
        }
        kept.push(character);
        used += columns;
    }
    kept.push('…');
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping_keeps_styles_and_indents_later_rows() {
        let mut line = Line::default();
        line.push("- ", Style::default());
        line.push("abcdef", Style::default().bold());
        let rows = wrap_line(&line, 5, 2);
        let texts: Vec<String> = rows.iter().map(Line::text).collect();
        assert_eq!(texts, ["- abc", "  def"]);
        assert!(rows[1].spans[1].style.attributes.has(Attribute::Bold));
    }

    #[test]
    fn truncation_counts_columns() {
        assert_eq!(truncate("你好世界", 5), "你好…");
        assert_eq!(truncate("short", 10), "short");
    }
}
