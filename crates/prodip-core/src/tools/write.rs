//! `write`: create or replace a whole file.

use std::io::ErrorKind;
use std::path::Path;

use serde_json::{Value, json};

use super::{diff, path_argument, required_str};
use crate::tool::{BoxFuture, Effect, Request, Tool, ToolContext, ToolOutput};

pub struct Write;

impl Tool for Write {
    fn name(&self) -> &'static str {
        "write"
    }

    fn description(&self) -> &'static str {
        "Create a file or replace its whole content. Prefer edit for changes to existing files."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" },
                "content": { "type": "string" },
            },
            "required": ["path", "content"],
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
            let text = match required_str(&arguments, "content") {
                Ok(text) => text,
                Err(message) => return ToolOutput::error(message),
            };
            if path.as_os_str().is_empty() {
                return ToolOutput::error("missing the string argument \"path\"");
            }
            if let Some(dir) = path.parent()
                && let Err(error) = tokio::fs::create_dir_all(dir).await
            {
                return ToolOutput::error(format!("creating {}: {error}", dir.display()));
            }
            let old = old_text(&path).await;
            if let Err(error) = tokio::fs::write(&path, text).await {
                return ToolOutput::error(format!("{}: {error}", path.display()));
            }
            let label = diff::label(&path, &context.project_dir);
            ToolOutput {
                diff: old.and_then(|old| diff::unified(&label, &old, text)),
                ..ToolOutput::text(format!(
                    "Wrote {} lines to {}",
                    text.lines().count(),
                    path.display()
                ))
            }
        })
    }
}

/// The file's text before the write: empty for a new file, `None` when it
/// cannot be read as text (a binary file), which only means no diff is shown.
async fn old_text(path: &Path) -> Option<String> {
    match tokio::fs::read_to_string(path).await {
        Ok(text) => Some(text),
        Err(error) if error.kind() == ErrorKind::NotFound => Some(String::new()),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SandboxConfig;
    use crate::tools::Edit;

    #[tokio::test]
    async fn writes_and_edits_report_a_diff() {
        let dir = std::env::temp_dir().join(format!("prodip-write-{}", std::process::id()));
        let context = ToolContext {
            project_dir: dir.clone(),
            session_dir: dir.clone(),
            sandbox: SandboxConfig::default(),
            events: None,
        };
        let created = Write
            .run(
                json!({ "path": "a.txt", "content": "one\ntwo\n" }),
                &context,
            )
            .await;
        assert_eq!(created.diff.as_deref(), Some("@@ a.txt:1\n+one\n+two"));
        let edited = Edit
            .run(
                json!({ "path": "a.txt", "old_string": "two", "new_string": "2" }),
                &context,
            )
            .await;
        assert_eq!(edited.diff.as_deref(), Some("@@ a.txt:2\n one\n-two\n+2"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
