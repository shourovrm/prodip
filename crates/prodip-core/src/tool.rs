//! What every tool provides, built in or from an MCP server.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent::Events;
use crate::config::SandboxConfig;
use crate::message::Part;

/// A boxed future, so tools of different types fit in one list.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What a call would do. Permissions decide from this whether to ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    ReadOnly,
    Edit,
    Execute,
    Network,
    Spend,
}

/// One call as permission rules see it. For `Bash(git log *)` the tool is
/// `Bash` and the subject is the command; for `Edit(src/**)` the subject is
/// the path; for `WebFetch(domain:docs.rs)` it is the domain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub tool: String,
    pub subject: String,
    pub effect: Effect,
}

/// What a tool hands back. Errors are output too: the model reads them and
/// can try again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolOutput {
    pub text: String,
    pub is_error: bool,
    /// Images for the model, such as a picture `read` opened.
    pub images: Vec<Part>,
    /// What an edit changed, as `@@ path:line`, then lines starting with " ", "-" or "+".
    pub diff: Option<String>,
}

impl ToolOutput {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
            ..Self::default()
        }
    }
}

/// What a running tool may need to know about its surroundings.
#[derive(Debug, Clone)]
pub struct ToolContext {
    /// The folder Prodip was started in. Relative paths start here.
    pub project_dir: PathBuf,
    /// Where generated files (images, videos) of this session go.
    pub session_dir: PathBuf,
    pub sandbox: SandboxConfig,
    /// Where `ask_user` sends its questions; `None` when no user can answer,
    /// as in a headless run.
    pub events: Option<Events>,
}

pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    /// One or two sentences for the model.
    fn description(&self) -> &str;
    /// JSON Schema of the arguments.
    fn parameters(&self) -> Value;
    /// What this call would do, for the permission check.
    fn request(&self, arguments: &Value) -> Request;
    fn run<'a>(&'a self, arguments: Value, context: &'a ToolContext) -> BoxFuture<'a, ToolOutput>;
}
