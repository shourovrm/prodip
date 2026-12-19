//! `read`: a text file with line numbers, or a picture for the model.

use std::fmt::Write as _;

use serde_json::{Value, json};

use super::{cut_to_limit, path_argument};
use crate::images;
use crate::tool::{BoxFuture, Effect, Request, Tool, ToolContext, ToolOutput};

pub struct Read {
    pub output_limit: usize,
}

impl Tool for Read {
    fn name(&self) -> &'static str {
        "read"
    }

    fn description(&self) -> &'static str {
        "Read a text file (with line numbers) or an image. Use offset and limit for long files."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "offset": { "type": "integer", "description": "First line to read, from 1" },
                "limit": { "type": "integer", "description": "Number of lines" },
            },
            "required": ["path"],
        })
    }

    fn request(&self, arguments: &Value) -> Request {
        Request {
            tool: "Read".to_string(),
            subject: path_argument(arguments, std::path::Path::new(""))
                .display()
                .to_string(),
            effect: Effect::ReadOnly,
        }
    }

    fn run<'a>(&'a self, arguments: Value, context: &'a ToolContext) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let path = path_argument(&arguments, &context.project_dir);
            if path.as_os_str().is_empty() {
                return ToolOutput::error("missing the string argument \"path\"");
            }
            let bytes = match tokio::fs::read(&path).await {
                Ok(bytes) => bytes,
                Err(error) => return ToolOutput::error(format!("{}: {error}", path.display())),
            };
            if images::is_image_path(&path) {
                return image_output(&bytes, &path);
            }
            let offset = line_argument(&arguments, "offset").unwrap_or(1).max(1);
            let limit = line_argument(&arguments, "limit").unwrap_or(usize::MAX);
            let text = numbered_lines(&String::from_utf8_lossy(&bytes), offset, limit);
            ToolOutput::text(cut_to_limit(
                text,
                self.output_limit,
                "Read on with offset.",
            ))
        })
    }
}

fn image_output(bytes: &[u8], path: &std::path::Path) -> ToolOutput {
    match images::image_part(bytes) {
        Ok(part) => ToolOutput {
            text: format!("{} is attached as an image.", path.display()),
            images: vec![part],
            ..ToolOutput::default()
        },
        Err(error) => ToolOutput::error(format!("{}: {error}", path.display())),
    }
}

fn line_argument(arguments: &Value, name: &str) -> Option<usize> {
    arguments
        .get(name)
        .and_then(Value::as_u64)
        .and_then(|number| usize::try_from(number).ok())
}

/// Lines `offset..offset + limit`, each prefixed with its number and a tab.
fn numbered_lines(text: &str, offset: usize, limit: usize) -> String {
    let mut numbered = String::new();
    for (index, line) in text.lines().enumerate().skip(offset - 1).take(limit) {
        let _ = writeln!(numbered, "{:>6}\t{line}", index + 1);
    }
    if numbered.is_empty() {
        return format!(
            "(no lines from line {offset}; the file has {} lines)",
            text.lines().count()
        );
    }
    numbered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_numbered_from_the_offset() {
        assert_eq!(numbered_lines("a\nb\nc\n", 2, 1), "     2\tb\n");
    }

    #[test]
    fn an_offset_past_the_end_says_so() {
        assert!(numbered_lines("a\n", 5, 10).contains("has 1 lines"));
    }
}
