//! The tools every session has. Everything else comes from skills, MCP
//! servers, the media tools or web search.

mod ask_user;
mod bash;
mod diff;
mod edit;
mod propose_skill;
mod read;
mod read_document;
#[cfg(unix)]
mod send_message;
mod web_fetch;
pub mod web_search;
mod write;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;

use crate::tool::Tool;

pub use ask_user::AskUser;
pub use bash::Bash;
pub use edit::Edit;
pub use propose_skill::ProposeSkill;
pub use read::Read;
pub use read_document::ReadDocument;
#[cfg(unix)]
pub use send_message::SendMessage;
pub use web_fetch::WebFetch;
pub use write::Write;

/// The built-in tools, in the order the model sees them.
#[must_use]
pub fn built_in(output_limit: usize, bash_timeout_secs: u64) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(Read { output_limit }),
        Arc::new(Write),
        Arc::new(Edit),
        Arc::new(Bash {
            output_limit,
            timeout_secs: bash_timeout_secs,
        }),
        Arc::new(ReadDocument { output_limit }),
        Arc::new(WebFetch {
            output_limit,
            http: reqwest::Client::new(),
        }),
        Arc::new(ProposeSkill),
        Arc::new(AskUser),
    ]
}

/// A path argument made absolute: `~/` is the home folder, anything else
/// relative is under the project.
pub(crate) fn resolve_path(argument: &str, project_dir: &Path) -> PathBuf {
    if let Some(rest) = argument.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    project_dir.join(argument)
}

/// The `path` argument, made absolute; empty when missing so the tool can
/// report the mistake.
pub(crate) fn path_argument(arguments: &Value, project_dir: &Path) -> PathBuf {
    let path = arguments
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if path.is_empty() {
        return PathBuf::new();
    }
    resolve_path(path, project_dir)
}

/// Cuts text longer than `limit` characters and says how much was left out.
pub(crate) fn cut_to_limit(text: String, limit: usize, how_to_read_on: &str) -> String {
    let Some((cut_at, _)) = text.char_indices().nth(limit) else {
        return text;
    };
    let left_out = text[cut_at..].chars().count();
    format!(
        "{}\n[cut: {left_out} more characters. {how_to_read_on}]",
        &text[..cut_at]
    )
}

/// One shell word: the text in single quotes, with each `'` closed, escaped
/// and reopened.
pub(crate) fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// A required string argument, or an error message for the model.
pub(crate) fn required_str<'a>(arguments: &'a Value, name: &str) -> Result<&'a str, String> {
    arguments
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing the string argument \"{name}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_are_under_the_project() {
        assert_eq!(
            resolve_path("src/a.rs", Path::new("/p")),
            PathBuf::from("/p/src/a.rs")
        );
        assert_eq!(
            resolve_path("/etc/hosts", Path::new("/p")),
            PathBuf::from("/etc/hosts")
        );
    }

    #[test]
    fn long_text_is_cut_with_a_note() {
        let text = cut_to_limit("abcdef".to_string(), 4, "Read on.");
        assert_eq!(text, "abcd\n[cut: 2 more characters. Read on.]");
        assert_eq!(cut_to_limit("abc".to_string(), 4, "x"), "abc");
    }
}
