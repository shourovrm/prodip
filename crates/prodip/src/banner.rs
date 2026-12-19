//! The start-up banner of decision D-003: a clay diya with a haloed flame and
//! three status lines beside it.

use crossterm::style::{Color, Stylize};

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

/// The banner's lines, ready to print.
pub fn lines(info: &BannerInfo<'_>, width: u16, color: bool) -> Vec<String> {
    let status = status_lines(info, color);
    if width < LAMP_MIN_WIDTH {
        return vec![format!("🪔 {}", status.join(&grey(" · ", color)))];
    }
    let lamp = lamp_rows(color);
    let mut lines = Vec::new();
    for (row, (art, visible_width)) in lamp.into_iter().enumerate() {
        let padding = " ".repeat(LAMP_WIDTH - visible_width);
        let status_line = status.get(row).cloned().unwrap_or_default();
        lines.push(
            format!("{art}{padding}{status_line}")
                .trim_end()
                .to_string(),
        );
    }
    lines
}

fn status_lines(info: &BannerInfo<'_>, color: bool) -> Vec<String> {
    let version = env!("CARGO_PKG_VERSION");
    let name = if color {
        "prodip".with(AMBER).to_string()
    } else {
        "prodip".to_string()
    };
    let model = if color {
        info.model.with(LIGHT_CLAY).to_string()
    } else {
        info.model.to_string()
    };
    let tokens = format_count(info.prompt_tokens);
    let tokens = if color {
        tokens.with(GREEN).to_string()
    } else {
        tokens
    };
    vec![
        format!("{name}{}{model}", grey(&format!(" {version} · "), color)),
        grey(info.folder, color),
        format!(
            "{}{tokens}{}",
            grey("prompt ~", color),
            grey(" tokens", color)
        ),
    ]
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

/// Each row of the lamp with its width in terminal columns.
fn lamp_rows(color: bool) -> Vec<(String, usize)> {
    let mut rows = Vec::new();
    for pieces in LAMP {
        let mut row = String::new();
        let mut width = 0;
        for (text, shade) in pieces {
            width += text.chars().count();
            row.push_str(&if color {
                text.with(*shade).to_string()
            } else {
                (*text).to_string()
            });
        }
        rows.push((row, width));
    }
    rows
}

fn grey(text: &str, color: bool) -> String {
    if color {
        text.with(GREY).to_string()
    } else {
        text.to_string()
    }
}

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
        let lines = lines(&info(), 80, false);
        assert_eq!(lines[0], "   ░▗▖░      prodip 0.1.0 · qwen/qwen4-35b-a3b");
        assert_eq!(lines[1], "  ░▟██▙░     ~/repos/jonaki");
        assert_eq!(lines[2], "  ░▜██▛░     prompt ~1,240 tokens");
        assert_eq!(lines[4], " ▜██████▛");
    }

    #[test]
    fn a_narrow_terminal_gets_one_line() {
        let lines = lines(&info(), 40, false);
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
