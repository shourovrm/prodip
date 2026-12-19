//! Questions the model asks the user to clear something up, as Claude
//! Code's `AskUserQuestion` does. The `ask_user` tool builds them and the
//! screen shows them; this file is the shape both share.

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Question {
    pub question: String,
    /// A short label for the question, such as "Database".
    pub header: String,
    pub options: Vec<Choice>,
    /// Whether the user may pick several options.
    #[serde(default)]
    pub multi_select: bool,
}

/// One offered answer. The user can always type their own instead.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Choice {
    pub label: String,
    pub description: String,
}
