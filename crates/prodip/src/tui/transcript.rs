//! How each kind of step looks once it is printed into the scrollback.

use crossterm::style::{Color, Stylize};
use prodip_core::message::ToolCall;
use prodip_core::tool::ToolOutput;
use serde_json::Value;

const ACCENT: Color = Color::Rgb {
    r: 0xff,
    g: 0xb7,
    b: 0x03,
};
const DIM: Color = Color::Rgb {
    r: 0x8a,
    g: 0x8a,
    b: 0x8a,
};
const ERROR: Color = Color::Rgb {
    r: 0xe0,
    g: 0x5a,
    b: 0x4f,
};
const NOTICE: Color = Color::Rgb {
    r: 0xe0,
    g: 0xa0,
    b: 0x6a,
};

/// Lines of a tool result shown under its call; the model sees all of it.
const RESULT_PREVIEW_LINES: usize = 3;

pub fn user_message(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| format!("{} {line}", "›".with(DIM)).with(DIM).to_string())
        .collect()
}

/// `● bash  git status`: the tool and its most telling argument.
pub fn tool_call(call: &ToolCall) -> String {
    format!(
        "{} {}  {}",
        "●".with(ACCENT),
        call.name.as_str().bold(),
        call_summary(&call.arguments).with(DIM)
    )
}

pub fn tool_result(output: &ToolOutput) -> Vec<String> {
    let color = if output.is_error { ERROR } else { DIM };
    let lines: Vec<&str> = output.text.lines().collect();
    let mut shown = Vec::new();
    for (index, line) in lines.iter().take(RESULT_PREVIEW_LINES).enumerate() {
        let lead = if index == 0 { "  ⎿ " } else { "    " };
        shown.push(
            format!("{lead}{}", truncate(line, 160))
                .with(color)
                .to_string(),
        );
    }
    if lines.len() > RESULT_PREVIEW_LINES {
        shown.push(
            format!("    … {} more lines", lines.len() - RESULT_PREVIEW_LINES)
                .with(DIM)
                .to_string(),
        );
    }
    shown
}

pub fn notice(text: &str) -> String {
    text.with(NOTICE).to_string()
}

pub fn error(text: &str) -> String {
    format!("error: {text}").with(ERROR).to_string()
}

pub fn dim(text: &str) -> String {
    text.with(DIM).to_string()
}

/// The argument a reader most wants to see: the command, path, task or prompt.
fn call_summary(arguments: &str) -> String {
    let Ok(parsed) = serde_json::from_str::<Value>(arguments) else {
        return truncate(arguments, 100);
    };
    for key in ["command", "path", "task", "prompt"] {
        if let Some(value) = parsed.get(key).and_then(Value::as_str) {
            return truncate(value.lines().next().unwrap_or_default(), 100);
        }
    }
    truncate(arguments, 100)
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let kept: String = text.chars().take(limit).collect();
    format!("{kept}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_prefers_the_command() {
        assert_eq!(
            call_summary("{\"command\":\"git status\",\"timeout_secs\":5}"),
            "git status"
        );
        assert_eq!(call_summary("not json"), "not json");
    }

    #[test]
    fn long_results_are_previewed() {
        let output = ToolOutput::text("1\n2\n3\n4\n5");
        let lines = tool_result(&output);
        assert_eq!(lines.len(), 4);
        assert!(lines[3].contains("2 more lines"));
    }
}
