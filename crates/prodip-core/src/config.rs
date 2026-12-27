//! Settings from `config.toml`. Three files are read in order, later ones
//! overriding earlier ones: the user's `~/.config/prodip/config.toml`, then,
//! in a trusted project, `.prodip/config.toml` and `.prodip/config.local.toml`.
//! Permission rule lists are joined instead of replaced, so a project can add
//! rules but never drop the user's deny rules.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use toml::Table;
pub use toml::Value;

use crate::{Context, Result, paths};

/// The model a fresh install talks to, and the cheap one for titles and
/// summaries.
pub const DEFAULT_MODEL: &str = "qwen/qwen4-35b-a3b";

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// The provider the conversation goes to, by its id in `providers.rs`,
    /// such as `"openrouter"` or `"openai"`.
    pub provider: String,
    /// The model id for the conversation, as the provider names it.
    pub model: String,
    /// A cheap model for session titles and compaction summaries.
    pub background_model: String,
    /// The models the user pinned, which `/model` offers.
    pub scoped_models: Vec<String>,
    /// Subagent type, such as `"explore"`, to the model it uses.
    pub subagent_models: BTreeMap<String, String>,
    pub openrouter: OpenRouterConfig,
    /// Options for one model, keyed by its id.
    pub models: BTreeMap<String, ModelOptions>,
    pub media: MediaConfig,
    /// Skills from `~/.claude/skills` to load, by folder name. The others
    /// stay out of the prompt; Prodip's own, plugin and project skills always load.
    pub claude_skills: Vec<String>,
    pub search: SearchConfig,
    pub compact: CompactConfig,
    pub statusline: StatusLineConfig,
    pub permissions: PermissionsConfig,
    pub sandbox: SandboxConfig,
    pub limits: Limits,
    pub git: GitConfig,
    /// MCP servers by name.
    pub mcp: BTreeMap<String, McpServerConfig>,
    /// Hook event, such as `"before-tool"`, to the commands it runs.
    pub hooks: BTreeMap<String, Vec<String>>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            provider: crate::providers::OPENROUTER.to_string(),
            model: DEFAULT_MODEL.to_string(),
            background_model: DEFAULT_MODEL.to_string(),
            scoped_models: vec![DEFAULT_MODEL.to_string()],
            subagent_models: BTreeMap::new(),
            openrouter: OpenRouterConfig::default(),
            models: BTreeMap::new(),
            media: MediaConfig::default(),
            claude_skills: Vec::new(),
            search: SearchConfig::default(),
            compact: CompactConfig::default(),
            statusline: StatusLineConfig::default(),
            permissions: PermissionsConfig::default(),
            sandbox: SandboxConfig::default(),
            limits: Limits::default(),
            git: GitConfig::default(),
            mcp: BTreeMap::new(),
            hooks: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OpenRouterConfig {
    pub base_url: String,
    /// The environment variable holding the API key. The key itself is never
    /// written to a file.
    pub key_env: String,
    /// `"price"`, `"throughput"` or `"latency"`; `OpenRouter`'s default when unset.
    pub sort: Option<String>,
    /// `"deny"` keeps requests away from providers that store prompts.
    pub data_collection: Option<String>,
    /// Only providers with zero data retention.
    pub zdr: Option<bool>,
}

impl Default for OpenRouterConfig {
    fn default() -> Self {
        Self {
            base_url: "https://openrouter.ai/api/v1".to_string(),
            key_env: "OPENROUTER_API_KEY".to_string(),
            sort: None,
            data_collection: None,
            zdr: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelOptions {
    /// Providers to try in order, such as `["deepinfra/fp4"]`.
    pub providers: Vec<String>,
    /// Whether `OpenRouter` may use other providers when these fail.
    pub allow_fallbacks: bool,
    /// `"none"`, `"low"`, `"medium"` or `"high"`.
    pub reasoning_effort: Option<String>,
}

impl Default for ModelOptions {
    fn default() -> Self {
        Self {
            providers: Vec::new(),
            allow_fallbacks: true,
            reasoning_effort: None,
        }
    }
}

/// Media tools appear only when their model is set.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MediaConfig {
    pub image_model: Option<String>,
    pub vector_model: Option<String>,
    pub video_model: Option<String>,
}

/// What the status line under the input shows, in this order.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StatusLineConfig {
    pub show: Vec<StatusItem>,
}

impl Default for StatusLineConfig {
    fn default() -> Self {
        Self {
            show: vec![
                StatusItem::Model,
                StatusItem::Mode,
                StatusItem::Context,
                StatusItem::Cost,
                StatusItem::Balance,
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusItem {
    Model,
    Mode,
    /// The share of the context window the last prompt filled.
    Context,
    /// This session's cost.
    Cost,
    /// The `OpenRouter` credit balance.
    Balance,
    Today,
    Month,
    /// What is left of the key's spending limit.
    KeyLimit,
}

impl StatusItem {
    pub const ALL: [Self; 8] = [
        Self::Model,
        Self::Mode,
        Self::Context,
        Self::Cost,
        Self::Balance,
        Self::Today,
        Self::Month,
        Self::KeyLimit,
    ];

    /// The name used in the config file.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Mode => "mode",
            Self::Context => "context",
            Self::Cost => "cost",
            Self::Balance => "balance",
            Self::Today => "today",
            Self::Month => "month",
            Self::KeyLimit => "key_limit",
        }
    }
}

/// When the conversation is compacted by itself, as in Claude Code.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CompactConfig {
    pub auto: bool,
    /// Compact once the prompt fills this share of the context window.
    pub at_percent: u8,
    /// The window in tokens; read from `OpenRouter` when unset.
    pub context_window: Option<u64>,
}

impl Default for CompactConfig {
    fn default() -> Self {
        Self {
            auto: true,
            at_percent: 50,
            context_window: None,
        }
    }
}

/// Web search services, tried in this order. A service whose key is not set
/// in its environment variable, such as `TAVILY_API_KEY`, is skipped.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SearchConfig {
    pub services: Vec<SearchService>,
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            services: vec![
                SearchService::Tavily,
                SearchService::Serper,
                SearchService::Ollama,
                SearchService::Exa,
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SearchService {
    Tavily,
    Serper,
    Ollama,
    Exa,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// Every call runs except dangerous ones (see `dangerous.rs`) and those
    /// an ask rule names, which ask.
    #[default]
    Auto,
    /// Read-only calls run; anything else asks.
    Default,
    /// File edits run; commands and network calls ask.
    AcceptEdits,
    /// Only read-only calls run.
    Plan,
    /// Everything runs. Meant for containers.
    Bypass,
}

/// Rules such as `Bash(git log *)`. Deny is checked first, then ask, then allow.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PermissionsConfig {
    pub mode: Mode,
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
    /// A model, such as `"typesafe/jev-1.14"`, asked through `OpenRouter`
    /// whether an auto-mode command no rule classifies may run without
    /// asking. Off when unset.
    pub reviewer: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SandboxConfig {
    /// Run `bash` in the sandbox (bubblewrap on Linux, `sandbox-exec` on
    /// macOS). Off on Windows, which has none.
    pub enabled: bool,
    /// Folders writable besides the project and `/tmp`.
    pub writable: Vec<String>,
    /// Folders replaced by an empty one. `~` means the home folder.
    pub hidden: Vec<String>,
    /// Whether commands may use the network. On until the allowlist proxy
    /// exists, because builds and git need it.
    pub network: bool,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            enabled: cfg!(not(windows)),
            writable: Vec::new(),
            hidden: ["~/.ssh", "~/.aws", "~/.gnupg", "~/.config/prodip"]
                .map(String::from)
                .to_vec(),
            network: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    /// Model calls per user message before the run stops.
    pub max_steps: u32,
    /// Tool output longer than this is cut, with a note on how to read on.
    pub tool_output_chars: usize,
    pub bash_timeout_secs: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_steps: 50,
            tool_output_chars: 30_000,
            bash_timeout_secs: 120,
        }
    }
}

/// Checkpoints before changes, and commits after them.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GitConfig {
    /// Snapshot the project before the first change of each turn, for `/undo`.
    pub checkpoints: bool,
    /// After a turn that changed files in a git repository, commit those
    /// files with a message from the background model.
    pub auto_commit: bool,
    pub commit_message: CommitStyle,
}

impl Default for GitConfig {
    fn default() -> Self {
        Self {
            checkpoints: true,
            auto_commit: false,
            commit_message: CommitStyle::Medium,
        }
    }
}

/// How long an automatic commit message is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CommitStyle {
    /// A Conventional Commits prefix and a few words.
    Concise,
    /// One Conventional Commits line of at most 72 characters.
    #[default]
    Medium,
    /// A subject line and two to five lines of body.
    Large,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpServerConfig {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

impl Config {
    /// The settings of `model` at `provider_id`, named as scoped models
    /// are: `[models."<id>"]` on `OpenRouter`, `[models."<provider>:<id>"]`
    /// elsewhere, since `AnonRouter` has models of the same id whose
    /// providers have other names.
    #[must_use]
    pub fn model_options(&self, provider_id: &str, model: &str) -> ModelOptions {
        self.models
            .get(&crate::providers::scoped_entry(provider_id, model))
            .cloned()
            .unwrap_or_default()
    }

    /// Reads the user's config and, when `trusted`, the project's.
    ///
    /// # Errors
    /// Fails on a file that exists but cannot be read or parsed.
    pub fn load(project_dir: &Path, trusted: bool) -> Result<Self> {
        let mut files = vec![paths::config_dir()?.join("config.toml")];
        if trusted {
            files.push(project_dir.join(".prodip/config.toml"));
            files.push(project_dir.join(".prodip/config.local.toml"));
        }
        Self::from_files(&files)
    }

    /// Merges the files that exist, in order. Missing files are skipped.
    ///
    /// # Errors
    /// Fails on a file that exists but cannot be read or parsed.
    pub fn from_files(files: &[PathBuf]) -> Result<Self> {
        let mut merged = Table::new();
        for file in files {
            if !file.exists() {
                continue;
            }
            let text = fs::read_to_string(file).context(format!("reading {}", file.display()))?;
            let layer: Table =
                toml::from_str(&text).context(format!("parsing {}", file.display()))?;
            merge(&mut merged, layer, "");
        }
        Value::Table(merged)
            .try_into()
            .context("checking the merged config")
    }
}

/// Later values replace earlier ones; tables merge key by key; the rule lists
/// under `[permissions]` are joined.
fn merge(base: &mut Table, layer: Table, path: &str) {
    for (key, value) in layer {
        let key_path = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        match (base.get_mut(&key), value) {
            (Some(Value::Table(existing)), Value::Table(added)) => {
                merge(existing, added, &key_path);
            }
            (Some(Value::Array(existing)), Value::Array(added))
                if key_path.starts_with("permissions.") =>
            {
                existing.extend(added);
            }
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

/// Whether the user has said this project's `.prodip/` may be loaded. A cloned
/// repository could carry hooks, so nothing in it runs before this.
///
/// # Errors
/// Fails when the trust list exists but cannot be read.
pub fn is_trusted(project_dir: &Path) -> Result<bool> {
    let list = trust_list_path()?;
    if !list.exists() {
        return Ok(false);
    }
    let text = fs::read_to_string(&list).context(format!("reading {}", list.display()))?;
    let project = project_dir.to_string_lossy();
    Ok(text.lines().any(|line| line == project))
}

/// Adds the project to the trust list.
///
/// # Errors
/// Fails when the trust list cannot be written.
pub fn trust(project_dir: &Path) -> Result<()> {
    use std::io::Write;
    let list = trust_list_path()?;
    if let Some(dir) = list.parent() {
        fs::create_dir_all(dir).context(format!("creating {}", dir.display()))?;
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&list)
        .context(format!("opening {}", list.display()))?;
    writeln!(file, "{}", project_dir.to_string_lossy()).context("writing the trust list")
}

/// Adds an allow rule to the project's `.prodip/config.local.toml`, the file
/// for one person's settings, as Claude Code's `settings.local.json` is.
///
/// # Errors
/// Fails when the file cannot be read, parsed or written.
pub fn add_local_allow_rule(project_dir: &Path, rule: &str) -> Result<()> {
    let path = project_dir.join(".prodip/config.local.toml");
    update_file(&path, |table| {
        let permissions = table
            .entry("permissions")
            .or_insert_with(|| Value::Table(Table::new()))
            .as_table_mut()
            .context("[permissions] is not a table")?;
        let allow = permissions
            .entry("allow")
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .context("permissions.allow is not a list")?;
        allow.push(Value::String(rule.to_string()));
        Ok(())
    })
}

/// Removes an allow rule from the project's `.prodip/config.local.toml`.
/// Returns whether the rule was there.
///
/// # Errors
/// Fails when the file cannot be read, parsed or written.
pub fn remove_local_allow_rule(project_dir: &Path, rule: &str) -> Result<bool> {
    let path = project_dir.join(".prodip/config.local.toml");
    let mut removed = false;
    update_file(&path, |table| {
        let allow = table
            .get_mut("permissions")
            .and_then(|permissions| permissions.get_mut("allow"))
            .and_then(Value::as_array_mut);
        if let Some(allow) = allow {
            let before = allow.len();
            allow.retain(|kept| kept.as_str() != Some(rule));
            removed = allow.len() < before;
        }
        Ok(())
    })?;
    Ok(removed)
}

/// Sets one value, such as `compact.at_percent`, in the user's config file.
/// The file is rewritten, so its comments are not kept.
///
/// # Errors
/// Fails when the file cannot be read, parsed or written.
pub fn set_user_value(dotted_key: &str, value: Value) -> Result<()> {
    let keys: Vec<&str> = dotted_key.split('.').collect();
    set_user_value_at(&keys, value)
}

/// Like [`set_user_value`], with the names given apart, for a name that
/// holds dots itself, as in `["models", "z-ai/glm-5.3-flash", "providers"]`.
///
/// # Errors
/// Fails when the file cannot be read, parsed or written, or a name on the
/// way is not a table.
pub fn set_user_value_at(keys: &[&str], value: Value) -> Result<()> {
    let path = paths::config_dir()?.join("config.toml");
    update_file(&path, |table| {
        let (last, keys) = keys.split_last().context("an empty setting name")?;
        let mut current = table;
        for key in keys {
            current = current
                .entry(key.to_string())
                .or_insert_with(|| Value::Table(Table::new()))
                .as_table_mut()
                .context(format!("[{key}] is not a table"))?;
        }
        current.insert(last.to_string(), value);
        Ok(())
    })
}

/// Makes `model` at `provider` the one new sessions start with. Both go in
/// one write, because a model id means nothing at another provider.
///
/// # Errors
/// Fails when the user's config file cannot be read, parsed or written.
pub fn save_model(provider: &str, model: &str) -> Result<()> {
    let path = paths::config_dir()?.join("config.toml");
    update_file(&path, |table| {
        table.insert("provider".to_string(), Value::String(provider.to_string()));
        table.insert("model".to_string(), Value::String(model.to_string()));
        Ok(())
    })
}

/// Reads a TOML file (empty when missing), changes it, and writes it back.
fn update_file(path: &Path, change: impl FnOnce(&mut Table) -> Result<()>) -> Result<()> {
    let mut table: Table = if path.exists() {
        let text = fs::read_to_string(path).context(format!("reading {}", path.display()))?;
        toml::from_str(&text).context(format!("parsing {}", path.display()))?
    } else {
        Table::new()
    };
    change(&mut table)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).context(format!("creating {}", dir.display()))?;
    }
    let text = toml::to_string(&table).context(format!("encoding {}", path.display()))?;
    fs::write(path, text).context(format!("writing {}", path.display()))
}

fn trust_list_path() -> Result<PathBuf> {
    Ok(paths::data_dir()?.join("trusted-projects"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_file(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn missing_files_give_the_defaults() {
        let config = Config::from_files(&[PathBuf::from("/nonexistent/config.toml")]).unwrap();
        assert_eq!(config.model, "qwen/qwen4-35b-a3b");
        assert_eq!(config.permissions.mode, Mode::Auto);
        assert!(config.sandbox.enabled);
    }

    #[test]
    fn later_files_override_values_and_join_rules() {
        let dir = std::env::temp_dir().join(format!("prodip-config-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let user = write_file(
            &dir,
            "user.toml",
            "model = \"a/one\"\n[permissions]\ndeny = [\"Read(./.env)\"]\n",
        );
        let project = write_file(
            &dir,
            "project.toml",
            "model = \"b/two\"\n[permissions]\nmode = \"acceptEdits\"\ndeny = [\"Bash(rm *)\"]\n",
        );
        let config = Config::from_files(&[user, project]).unwrap();
        assert_eq!(config.model, "b/two");
        assert_eq!(config.permissions.mode, Mode::AcceptEdits);
        assert_eq!(config.permissions.deny, ["Read(./.env)", "Bash(rm *)"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn local_allow_rules_are_added_and_removed() {
        let dir = std::env::temp_dir().join(format!("prodip-config-rules-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        add_local_allow_rule(&dir, "Bash(make *)").unwrap();
        add_local_allow_rule(&dir, "Bash(just *)").unwrap();
        assert!(remove_local_allow_rule(&dir, "Bash(make *)").unwrap());
        assert!(!remove_local_allow_rule(&dir, "Bash(make *)").unwrap());
        let config = Config::from_files(&[dir.join(".prodip/config.local.toml")]).unwrap();
        assert_eq!(config.permissions.allow, ["Bash(just *)"]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unknown_key_is_an_error() {
        let dir = std::env::temp_dir().join(format!("prodip-config-bad-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = write_file(&dir, "bad.toml", "modle = \"typo\"\n");
        assert!(Config::from_files(&[file]).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
