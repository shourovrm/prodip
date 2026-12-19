//! `write`: create or replace a whole file.

use serde_json::{Value, json};

use super::{path_argument, required_str};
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
            match tokio::fs::write(&path, text).await {
                Ok(()) => ToolOutput::text(format!(
                    "Wrote {} lines to {}",
                    text.lines().count(),
                    path.display()
                )),
                Err(error) => ToolOutput::error(format!("{}: {error}", path.display())),
            }
        })
    }
}
