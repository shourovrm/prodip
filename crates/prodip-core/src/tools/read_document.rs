//! `read_document`: the text of a PDF, Word, `PowerPoint`, Excel, `OpenDocument`,
//! EPUB or RTF file. The system's converters do the work, leaning on the OS
//! as D-001 says: `pdftotext` (poppler) for PDF and `pandoc` for the rest.
//! They run inside the sandbox, because a parser reading an untrusted file
//! is a common way in.

use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::{cut_to_limit, path_argument};
use crate::sandbox;
use crate::tool::{BoxFuture, Effect, Request, Tool, ToolContext, ToolOutput};

const TIMEOUT: Duration = Duration::from_mins(1);

pub struct ReadDocument {
    pub output_limit: usize,
}

impl Tool for ReadDocument {
    fn name(&self) -> &'static str {
        "read_document"
    }

    fn description(&self) -> &'static str {
        "Read the text of a pdf, docx, pptx, xlsx, odt, epub or rtf file. Use read for plain text files."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"],
        })
    }

    fn request(&self, arguments: &Value) -> Request {
        Request {
            tool: "Read".to_string(),
            subject: path_argument(arguments, Path::new(""))
                .display()
                .to_string(),
            effect: Effect::ReadOnly,
        }
    }

    fn run<'a>(&'a self, arguments: Value, context: &'a ToolContext) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let path = path_argument(&arguments, &context.project_dir);
            let extension = path
                .extension()
                .map(|extension| extension.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let Some(command) = converter(&extension, &path) else {
                return ToolOutput::error(format!(
                    "read_document reads pdf, docx, pptx, xlsx, odt, epub and rtf, not {}",
                    path.display()
                ));
            };
            match convert(&command, context).await {
                Ok(text) => ToolOutput::text(cut_to_limit(
                    text,
                    self.output_limit,
                    "Ask for a part of the document by page or section.",
                )),
                Err(message) => ToolOutput::error(message),
            }
        })
    }
}

/// The shell command that prints the document's text.
fn converter(extension: &str, path: &Path) -> Option<String> {
    let quoted = shell_quote(&path.to_string_lossy());
    match extension {
        "pdf" => Some(format!("pdftotext -layout {quoted} -")),
        "docx" | "pptx" | "xlsx" | "odt" | "epub" | "rtf" => {
            Some(format!("pandoc --to plain --wrap none {quoted}"))
        }
        _ => None,
    }
}

/// A PDF that `web_fetch` downloaded, saved in the session's folder and read
/// like a file.
pub(crate) async fn pdf_bytes_as_text(
    bytes: &[u8],
    context: &ToolContext,
) -> Result<String, String> {
    let dir = context.session_dir.join("downloads");
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|error| format!("creating {}: {error}", dir.display()))?;
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    let path = dir.join(format!("fetched-{millis}.pdf"));
    tokio::fs::write(&path, bytes)
        .await
        .map_err(|error| format!("writing {}: {error}", path.display()))?;
    let command = format!(
        "pdftotext -layout {} -",
        shell_quote(&path.to_string_lossy())
    );
    convert(&command, context).await
}

async fn convert(command: &str, context: &ToolContext) -> Result<String, String> {
    let mut process = sandbox::shell_command(&context.sandbox, &context.project_dir, command)
        .map_err(|error| error.to_string())?;
    process.stdin(Stdio::null()).kill_on_drop(true);
    let output = tokio::time::timeout(TIMEOUT, process.output())
        .await
        .map_err(|_| format!("`{command}` took longer than {} s", TIMEOUT.as_secs()))?
        .map_err(|error| format!("could not run `{command}`: {error}"))?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        return Err(format!("`{command}` failed: {}", said.trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// One shell word: the text in single quotes, with each `'` closed, escaped
/// and reopened.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_of_document_has_its_converter() {
        let path = Path::new("/d/it's.pdf");
        assert_eq!(
            converter("pdf", path).unwrap(),
            r"pdftotext -layout '/d/it'\''s.pdf' -"
        );
        assert!(converter("xlsx", path).unwrap().starts_with("pandoc"));
        assert_eq!(converter("txt", path), None);
    }
}
