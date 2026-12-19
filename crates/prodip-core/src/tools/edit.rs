//! `edit`: replace an exact piece of text in a file.

use serde_json::{Value, json};

use super::{diff, path_argument, required_str};
use crate::tool::{BoxFuture, Effect, Request, Tool, ToolContext, ToolOutput};

pub struct Edit;

impl Tool for Edit {
    fn name(&self) -> &'static str {
        "edit"
    }

    fn description(&self) -> &'static str {
        "Replace old_string with new_string in a file. old_string must match exactly once unless replace_all is true."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "old_string": { "type": "string" },
                "new_string": { "type": "string" },
                "replace_all": { "type": "boolean" },
            },
            "required": ["path", "old_string", "new_string"],
        })
    }

    fn request(&self, arguments: &Value) -> Request {
        Request {
            tool: "Edit".to_string(),
            subject: path_argument(arguments, std::path::Path::new(""))
                .display()
                .to_string(),
            effect: Effect::Edit,
        }
    }

    fn run<'a>(&'a self, arguments: Value, context: &'a ToolContext) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let path = path_argument(&arguments, &context.project_dir);
            let text = match tokio::fs::read_to_string(&path).await {
                Ok(text) => text,
                Err(error) => return ToolOutput::error(format!("{}: {error}", path.display())),
            };
            let replace_all = arguments
                .get("replace_all")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let changed = match replace(&text, &arguments, replace_all) {
                Ok(changed) => changed,
                Err(message) => return ToolOutput::error(format!("{}: {message}", path.display())),
            };
            if let Err(error) = tokio::fs::write(&path, &changed).await {
                return ToolOutput::error(format!("{}: {error}", path.display()));
            }
            ToolOutput {
                diff: diff::unified(&diff::label(&path, &context.project_dir), &text, &changed),
                ..ToolOutput::text(format!("Edited {}", path.display()))
            }
        })
    }
}

/// The text with `old_string` replaced, or why it could not be.
fn replace(text: &str, arguments: &Value, replace_all: bool) -> Result<String, String> {
    let old = required_str(arguments, "old_string")?;
    let new = required_str(arguments, "new_string")?;
    if old.is_empty() {
        return Err("old_string is empty".to_string());
    }
    let matches = text.matches(old).count();
    if matches == 0 {
        return Err(
            "old_string was not found; read the file and copy the text exactly".to_string(),
        );
    }
    if matches > 1 && !replace_all {
        return Err(format!(
            "old_string matches {matches} times; add context or set replace_all"
        ));
    }
    Ok(text.replace(old, new))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(old: &str, new: &str) -> Value {
        json!({ "path": "f", "old_string": old, "new_string": new })
    }

    #[test]
    fn replaces_a_unique_match() {
        assert_eq!(
            replace("a b c", &arguments("b", "x"), false).unwrap(),
            "a x c"
        );
    }

    #[test]
    fn refuses_an_ambiguous_match_unless_asked() {
        assert!(
            replace("b b", &arguments("b", "x"), false)
                .unwrap_err()
                .contains("2 times")
        );
        assert_eq!(replace("b b", &arguments("b", "x"), true).unwrap(), "x x");
    }

    #[test]
    fn says_when_nothing_matches() {
        assert!(
            replace("abc", &arguments("z", "x"), false)
                .unwrap_err()
                .contains("not found")
        );
    }
}
