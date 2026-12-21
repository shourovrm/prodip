//! The start-up banner of decision D-003: a pixel-art clay diya with its
//! flame, and three status lines beside it.

use crossterm::style::Color;

use crate::tui::text::{Line, Style};

const AMBER: Color = rgb(0xff, 0xb7, 0x03);
const LIGHT_CLAY: Color = rgb(0xe0, 0xa0, 0x6a);
const GREY: Color = rgb(0x8a, 0x8a, 0x8a);
const GREEN: Color = rgb(0xa7, 0xd9, 0x8a);

/// The narrowest terminal that gets the full lamp; narrower ones get one line.
const LAMP_MIN_WIDTH: u16 = 50;
/// Columns between the lamp and the status lines.
const GAP: &str = "   ";
/// The lamp's terminal row beside which the status lines start.
const STATUS_FIRST_ROW: usize = 1;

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
    let mut lines = lamp_rows();
    for (index, status_line) in status.into_iter().enumerate() {
        let line = &mut lines[STATUS_FIRST_ROW + index];
        line.push(GAP, Style::default());
        line.spans.extend(status_line.spans);
    }
    lines
}

/// The lamp in terminal rows. Each cell holds two pixels, one above the
/// other: `▀` in the top pixel's colour over the bottom one's as background,
/// `▄` when only the bottom is set, a space when neither is.
fn lamp_rows() -> Vec<Line> {
    LAMP.chunks(2)
        .map(|pair| {
            let mut line = Line::default();
            for (top, bottom) in pair[0].chars().zip(pair[1].chars()) {
                let (text, style) = match (shade(top), shade(bottom)) {
                    (None, None) => (" ", Style::default()),
                    (Some(top), None) => ("▀", Style::color(top)),
                    (None, Some(bottom)) => ("▄", Style::color(bottom)),
                    (Some(top), Some(bottom)) => ("▀", Style::color(top).on(bottom)),
                };
                line.push(text, style);
            }
            line
        })
        .collect()
}

/// The colour of a pixel in `LAMP`; `.` is empty.
fn shade(pixel: char) -> Option<Color> {
    let color = match pixel {
        'F' => rgb(0xf8, 0x67, 0x00), // flame edge
        'Y' => rgb(0xff, 0xd9, 0x02), // flame
        'W' => rgb(0xff, 0xf4, 0xa0), // flame core
        'R' => rgb(0xf5, 0x91, 0x02), // rim
        'D' => rgb(0x5c, 0x19, 0x03), // oil inside
        'L' => rgb(0xfb, 0xc1, 0x41), // light band
        'C' => rgb(0xa9, 0x32, 0x0b), // clay
        'H' => rgb(0xfb, 0xd9, 0x71), // light squares
        'K' => rgb(0x77, 0x20, 0x07), // dark clay
        _ => return None,
    };
    Some(color)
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

/// The lamp as pixels, 13 wide and 14 tall; `shade` gives each letter's colour.
const LAMP: [&str; 14] = [
    "......F......",
    ".....FYF.....",
    ".....YYY.....",
    ".....YWY.....",
    ".....YWY.....",
    ".....FYF.....",
    "RRRRRDFDRRRRR",
    "KRDDDDDDDDDRK",
    "KCLLLLLLLLLCK",
    "KCCCCCCCCCCCK",
    ".CHCCHCHCCHC.",
    "..KCCCCCCCK..",
    "...KCCCCCK...",
    ".............",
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
        assert_eq!(
            lines,
            [
                "     ▄▀▄",
                &format!(
                    "     ▀▀▀        prodip {} · qwen/qwen4-35b-a3b",
                    env!("CARGO_PKG_VERSION")
                ),
                "     ▀▀▀        ~/repos/jonaki",
                "▀▀▀▀▀▀▀▀▀▀▀▀▀   prompt ~1,240 tokens",
                "▀▀▀▀▀▀▀▀▀▀▀▀▀",
                " ▀▀▀▀▀▀▀▀▀▀▀",
                "   ▀▀▀▀▀▀▀",
            ]
        );
    }

    #[test]
    fn a_narrow_terminal_gets_one_line() {
        let lines: Vec<String> = lines(&info(), 40).iter().map(Line::text).collect();
        assert_eq!(
            lines,
            [format!(
                "🪔 prodip {} · qwen/qwen4-35b-a3b · ~/repos/jonaki · prompt ~1,240 tokens",
                env!("CARGO_PKG_VERSION")
            )]
        );
    }

    #[test]
    fn counts_are_grouped_by_thousands() {
        assert_eq!(format_count(7), "7");
        assert_eq!(format_count(1_240), "1,240");
        assert_eq!(format_count(1_234_567), "1,234,567");
    }
}
