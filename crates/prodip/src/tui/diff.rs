//! What an edit changed, drawn as Claude Code draws it: a summary line,
//! then each line with its number, removed lines on a red band and added
//! lines on a green one. The diff text comes from the core's `edit` and
//! `write`: `@@ path:line`, then lines starting with " ", "-" or "+".

use super::text::{DIM, Line, Span, Style, code_spans, display_width, wrap_line};
use crossterm::style::Color;
use prodip_core::highlight::Highlighter;

/// Diff lines shown under the call; the rest is counted.
const PREVIEW_LINES: usize = 40;
const REMOVED_BACKGROUND: Color = Color::Rgb {
    r: 0x4a,
    g: 0x1c,
    b: 0x22,
};
const ADDED_BACKGROUND: Color = Color::Rgb {
    r: 0x1c,
    g: 0x40,
    b: 0x26,
};
const REMOVED_SIGN: Color = Color::Rgb {
    r: 0xff,
    g: 0x8a,
    b: 0x8a,
};
const ADDED_SIGN: Color = Color::Rgb {
    r: 0x8f,
    g: 0xe0,
    b: 0x8f,
};
/// Where the numbers start, under the tool's name.
const INDENT: &str = "  ";

/// One line of the diff with the number it has in the file.
struct DiffLine<'a> {
    sign: char,
    number: usize,
    text: &'a str,
}

pub fn lines(diff: &str, width: usize) -> Vec<Line> {
    let numbered = numbered(diff);
    let added = numbered.iter().filter(|line| line.sign == '+').count();
    let removed = numbered.iter().filter(|line| line.sign == '-').count();
    let mut lines = vec![Line::styled(
        &format!("{INDENT}⎿ {}", summary(added, removed)),
        Style::color(DIM),
    )];
    let number_width = numbered
        .iter()
        .map(|line| line.number.to_string().len())
        .max()
        .unwrap_or(1);
    // The old and the new file are coloured apart, so an open comment in
    // removed lines does not run on into the added ones.
    let path = diff
        .lines()
        .next()
        .and_then(|header| header.strip_prefix("@@ "))
        .and_then(|header| header.rsplit_once(':'))
        .map(|(path, _)| path);
    let mut old_file = path.and_then(Highlighter::for_path);
    let mut new_file = old_file.clone();
    for line in numbered.iter().take(PREVIEW_LINES) {
        let code = match line.sign {
            '-' => code_spans(line.text, old_file.as_mut(), None),
            '+' => code_spans(line.text, new_file.as_mut(), None),
            _ => {
                code_spans(line.text, old_file.as_mut(), None);
                code_spans(line.text, new_file.as_mut(), None)
            }
        };
        lines.extend(row(line, code, number_width, width));
    }
    let more = numbered.len().saturating_sub(PREVIEW_LINES) + left_out(diff);
    if more > 0 {
        lines.push(Line::styled(
            &format!("{INDENT}  … {more} more lines"),
            Style::color(DIM),
        ));
    }
    lines
}

/// A hunk of a git patch: the file, the line it starts at in the new file,
/// and its rows starting with " ", "-" or "+".
struct Hunk<'a> {
    path: &'a str,
    start: usize,
    rows: Vec<&'a str>,
}

/// A git patch, such as a subagent's changes, drawn as an edit's diff is:
/// each file's name, then its hunks numbered as in the file.
pub fn patch_lines(patch: &str, width: usize) -> Vec<Line> {
    let mut shown = Vec::new();
    let mut shown_path = "";
    for hunk in hunks(patch) {
        if hunk.path != shown_path {
            shown.push(Line::styled(
                &format!("▸ {}", hunk.path),
                Style::color(DIM).bold(),
            ));
            shown_path = hunk.path;
        }
        let context_before = hunk
            .rows
            .iter()
            .take_while(|row| row.starts_with(' '))
            .count();
        let mut text = format!("@@ {}:{}", hunk.path, hunk.start + context_before);
        for row in &hunk.rows {
            text.push('\n');
            text.push_str(row);
        }
        shown.extend(lines(&text, width));
    }
    shown
}

fn hunks(patch: &str) -> Vec<Hunk<'_>> {
    let mut hunks: Vec<Hunk<'_>> = Vec::new();
    let mut file = "";
    for row in patch.lines() {
        if let Some(name) = row.strip_prefix("+++ b/") {
            file = name;
        } else if let Some(range) = row.strip_prefix("@@ -") {
            // `a,b +c,d @@`: the hunk starts at line c of the new file.
            let start = range
                .split_once(" +")
                .and_then(|(_, new)| new.split([',', ' ']).next())
                .and_then(|number| number.parse().ok())
                .unwrap_or(1);
            hunks.push(Hunk {
                path: file,
                start,
                rows: Vec::new(),
            });
        } else if let Some(hunk) = hunks.last_mut()
            && !row.starts_with("--- ")
            && !row.starts_with("+++ ")
            && row.starts_with([' ', '-', '+'])
        {
            hunk.rows.push(row);
        }
    }
    hunks
}

/// `Added 6 lines, removed 2 lines`, leaving out a part that is zero.
fn summary(added: usize, removed: usize) -> String {
    let count = |number: usize, verb: &str| {
        let plural = if number == 1 { "" } else { "s" };
        format!("{verb} {number} line{plural}")
    };
    match (added, removed) {
        (0, 0) => "No change".to_string(),
        (_, 0) => count(added, "Added"),
        (0, _) => count(removed, "Removed"),
        _ => format!("{}, {}", count(added, "Added"), count(removed, "removed")),
    }
}

/// Gives each line its number. The header names the first changed line;
/// the unchanged lines before it come first. A removed line has its old
/// number, the others their new one.
fn numbered(diff: &str) -> Vec<DiffLine<'_>> {
    let mut rows = diff.lines();
    let first_change = rows
        .next()
        .and_then(|header| header.rsplit(':').next())
        .and_then(|number| number.trim().parse::<usize>().ok())
        .unwrap_or(1);
    let body: Vec<&str> = rows.filter(|row| !row.starts_with(" … ")).collect();
    let context_before = body.iter().take_while(|row| row.starts_with(' ')).count();
    let mut old_number = first_change.saturating_sub(context_before).max(1);
    let mut new_number = old_number;
    let mut numbered = Vec::new();
    for row in body {
        let sign = row.chars().next().unwrap_or(' ');
        let text = row.get(1..).unwrap_or_default();
        let number = if sign == '-' { old_number } else { new_number };
        match sign {
            '-' => old_number += 1,
            '+' => new_number += 1,
            _ => {
                old_number += 1;
                new_number += 1;
            }
        }
        numbered.push(DiffLine { sign, number, text });
    }
    numbered
}

/// The lines the core cut from a long diff, from its `… N more lines`.
fn left_out(diff: &str) -> usize {
    diff.lines()
        .filter_map(|row| {
            row.strip_prefix(" … ")?
                .strip_suffix(" more lines")?
                .parse::<usize>()
                .ok()
        })
        .sum()
}

/// `  189 - text`, wrapped under the text, on its band to the right edge.
fn row(line: &DiffLine<'_>, code: Vec<Span>, number_width: usize, width: usize) -> Vec<Line> {
    let (background, sign_color) = match line.sign {
        '-' => (Some(REMOVED_BACKGROUND), REMOVED_SIGN),
        '+' => (Some(ADDED_BACKGROUND), ADDED_SIGN),
        _ => (None, DIM),
    };
    let on = |style: Style| match background {
        Some(color) => style.on(color),
        None => style,
    };
    let mut row = Line {
        fill: background,
        ..Line::default()
    };
    row.push(INDENT, Style::default());
    row.push(
        &format!("{:>number_width$} ", line.number),
        on(Style::color(DIM)),
    );
    row.push(&format!("{} ", line.sign), on(Style::color(sign_color)));
    for mut span in code {
        span.style.background = background;
        span.text = span.text.replace('\t', "    ");
        row.spans.push(span);
    }
    let hanging = display_width(INDENT) + number_width + 3;
    wrap_line(&row, width, hanging)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(lines: &[Line]) -> Vec<String> {
        lines
            .iter()
            .map(|line| line.text().trim_end().to_string())
            .collect()
    }

    #[test]
    fn lines_are_numbered_from_the_context_before_the_change() {
        let shown = lines("@@ a.rs:5\n 2\n 3\n 4\n-old\n+new\n+more\n 6", 40);
        assert_eq!(
            texts(&shown),
            [
                "  ⎿ Added 2 lines, removed 1 line",
                "  2   2",
                "  3   3",
                "  4   4",
                "  5 - old",
                "  5 + new",
                "  6 + more",
                "  7   6",
            ]
        );
        assert_eq!(shown[4].fill, Some(REMOVED_BACKGROUND));
    }

    #[test]
    fn a_git_patch_shows_each_file_and_numbers_its_hunks() {
        let patch = "diff --git a/main.rs b/main.rs\nindex f328e4d..f314c81 100644\n--- a/main.rs\n+++ b/main.rs\n@@ -1 +1,3 @@\n fn main() {}\n+\n+fn add() {}\ndiff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+x\n";
        assert_eq!(
            texts(&patch_lines(patch, 40)),
            [
                "▸ main.rs",
                "  ⎿ Added 2 lines",
                "  1   fn main() {}",
                "  2 +",
                "  3 + fn add() {}",
                "▸ new.txt",
                "  ⎿ Added 1 line",
                "  1 + x",
            ]
        );
    }

    #[test]
    fn a_new_file_counts_its_lines_and_what_the_core_cut() {
        let shown = lines("@@ n:1\n+a\n+b\n … 5 more lines", 40);
        assert_eq!(texts(&shown)[0], "  ⎿ Added 2 lines");
        assert_eq!(texts(&shown).last().unwrap(), "    … 5 more lines");
    }
}
