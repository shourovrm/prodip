//! The start-up banner of decision D-003: a clay diya with a haloed flame and
//! three status lines beside it.

use crossterm::style::Color;

use crate::tui::text::{Line, Style};

const CORE: Color = rgb(0xff, 0xf3, 0xb0);
const AMBER: Color = rgb(0xff, 0xb7, 0x03);
const ORANGE: Color = rgb(0xfb, 0x85, 0x00);
const RED: Color = rgb(0xd9, 0x48, 0x0f);
const GLOW: Color = rgb(0xc9, 0x8a, 0x10);
const CLAY: Color = rgb(0xb5, 0x65, 0x2e);
const LIGHT_CLAY: Color = rgb(0xe0, 0xa0, 0x6a);
const GREY: Color = rgb(0x8a, 0x8a, 0x8a);
const GREEN: Color = rgb(0xa7, 0xd9, 0x8a);

/// The narrowest terminal that gets the full lamp; narrower ones get one line.
const LAMP_MIN_WIDTH: u16 = 50;
const LAMP_WIDTH: usize = 13;

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::Rgb { r, g, b }
}

pub struct BannerInfo<'a> {
    pub model: &'a str,
    pub folder: &'a str,
    pub prompt_tokens: u64,
}

/// The banner's lines.
pub fn lines(info: &BannerInfo<'_>, width: u16) -> Vec<Line> {
    let status = status_lines(info);
    if width < LAMP_MIN_WIDTH {
        let mut line = Line::plain("🪔 ");
        for (index, part) in status.into_iter().enumerate() {
            if index > 0 {
                line.push(" · ", Style::color(GREY));
            }
            line.spans.extend(part.spans);
        }
        return vec![line];
    }
    let mut lines = Vec::new();
    for (row, pieces) in LAMP.iter().enumerate() {
        let mut line = Line::default();
        let mut width = 0;
        for (text, shade) in *pieces {
            width += text.chars().count();
            line.push(text, Style::color(*shade));
        }
        line.push(&" ".repeat(LAMP_WIDTH - width), Style::default());
        if let Some(status_line) = status.get(row) {
            line.spans.extend(status_line.spans.clone());
        }
        lines.push(line);
    }
    lines
}

fn status_lines(info: &BannerInfo<'_>) -> Vec<Line> {
    let version = env!("CARGO_PKG_VERSION");
    let mut name = Line::styled("prodip", Style::color(AMBER));
    name.push(&format!(" {version} · "), Style::color(GREY));
    name.push(info.model, Style::color(LIGHT_CLAY));
    let mut tokens = Line::styled("prompt ~", Style::color(GREY));
    tokens.push(&format_count(info.prompt_tokens), Style::color(GREEN));
    tokens.push(" tokens", Style::color(GREY));
    vec![name, Line::styled(info.folder, Style::color(GREY)), tokens]
}

/// The lamp, row by row, as pieces of text with their colour.
const LAMP: [&[(&str, Color)]; 6] = [
    &[("   ", GREY), ("░", GLOW), ("▗▖", CORE), ("░", GLOW)],
    &[
        ("  ", GREY),
        ("░", GLOW),
        ("▟", ORANGE),
        ("█", AMBER),
        ("█", CORE),
        ("▙", ORANGE),
        ("░", GLOW),
    ],
    &[
        ("  ", GREY),
        ("░", GLOW),
        ("▜", ORANGE),
        ("██", AMBER),
        ("▛", ORANGE),
        ("░", GLOW),
    ],
    &[("   ", GREY), ("░", GLOW), ("▀▀", RED), ("░", GLOW)],
    &[(" ", GREY), ("▜██████▛", CLAY)],
    &[("   ", GREY), ("▀▀▀▀", CLAY)],
];

/// 1240 becomes "1,240".
fn format_count(count: u64) -> String {
    let digits = count.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> BannerInfo<'static> {
        BannerInfo {
            model: "qwen/qwen4-35b-a3b",
            folder: "~/repos/jonaki",
            prompt_tokens: 1240,
        }
    }

    #[test]
    fn the_wide_banner_matches_the_design() {
        let lines: Vec<String> = lines(&info(), 80)
            .iter()
            .map(|line| line.text().trim_end().to_string())
            .collect();
        assert_eq!(lines[0], "   ░▗▖░      prodip 0.1.0 · qwen/qwen4-35b-a3b");
        assert_eq!(lines[1], "  ░▟██▙░     ~/repos/jonaki");
        assert_eq!(lines[2], "  ░▜██▛░     prompt ~1,240 tokens");
        assert_eq!(lines[4], " ▜██████▛");
    }

    #[test]
    fn a_narrow_terminal_gets_one_line() {
        let lines: Vec<String> = lines(&info(), 40).iter().map(Line::text).collect();
        assert_eq!(
            lines,
            ["🪔 prodip 0.1.0 · qwen/qwen4-35b-a3b · ~/repos/jonaki · prompt ~1,240 tokens"]
        );
    }

    #[test]
    fn counts_are_grouped_by_thousands() {
        assert_eq!(format_count(7), "7");
        assert_eq!(format_count(1_240), "1,240");
        assert_eq!(format_count(1_234_567), "1,234,567");
    }
}
