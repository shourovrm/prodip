//! Hooks: shell commands run on events, with Claude Code's protocol. The
//! event payload arrives as JSON on stdin; exit 0 continues, exit 2 blocks
//! with stderr as the reason, and any other exit only warns.
//!
//! The config's `[hooks]` table and a plugin's `hooks/hooks.toml` have the
//! same shape: `before-tool = ["./check.sh"]`. A plugin's commands run in
//! the plugin's folder.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use super::Plugin;
use crate::{Context, Error, Result};

const TIMEOUT: Duration = Duration::from_mins(1);

/// The exit code that blocks the action, as in Claude Code.
const BLOCK_EXIT_CODE: i32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HookEvent {
    SessionStart,
    BeforeMessage,
    BeforeTool,
    AfterTool,
    AfterRun,
}

const EVENTS: [HookEvent; 5] = [
    HookEvent::SessionStart,
    HookEvent::BeforeMessage,
    HookEvent::BeforeTool,
    HookEvent::AfterTool,
    HookEvent::AfterRun,
];

impl HookEvent {
    /// The name used in config files, such as `before-tool`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::SessionStart => "session-start",
            Self::BeforeMessage => "before-message",
            Self::BeforeTool => "before-tool",
            Self::AfterTool => "after-tool",
            Self::AfterRun => "after-run",
        }
    }

    fn from_name(name: &str) -> Result<Self> {
        for event in EVENTS {
            if event.name() == name {
                return Ok(event);
            }
        }
        let known: Vec<&str> = EVENTS.iter().map(|event| event.name()).collect();
        Err(Error::new(format!(
            "unknown hook event {name}; known events: {}",
            known.join(", ")
        )))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookOutcome {
    Continue { warnings: Vec<String> },
    Block { reason: String },
}

#[derive(Debug, Clone)]
struct HookCommand {
    command: String,
    /// The plugin folder for a plugin's hook; the current folder otherwise.
    dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct Hooks {
    commands: BTreeMap<HookEvent, Vec<HookCommand>>,
}

impl Hooks {
    /// The config's hooks first, then each enabled plugin's.
    ///
    /// # Errors
    /// Fails on an unknown event name or a `hooks.toml` that cannot be read.
    pub fn load(config_hooks: &BTreeMap<String, Vec<String>>, plugins: &[Plugin]) -> Result<Self> {
        let mut hooks = Self::default();
        hooks.add(config_hooks, None)?;
        for plugin in plugins.iter().filter(|plugin| plugin.enabled) {
            let plugin_hooks = read_hooks_file(&plugin.dir)?;
            hooks.add(&plugin_hooks, Some(&plugin.dir))?;
        }
        Ok(hooks)
    }

    /// Runs the event's commands in order and stops at the first that blocks.
    pub async fn run(&self, event: HookEvent, payload: &Value) -> HookOutcome {
        let mut warnings = Vec::new();
        let Some(commands) = self.commands.get(&event) else {
            return HookOutcome::Continue { warnings };
        };
        let payload = payload.to_string();
        for hook in commands {
            match run_one(hook, &payload).await {
                Ok(()) => {}
                Err(Stop::Block(reason)) => return HookOutcome::Block { reason },
                Err(Stop::Warn(warning)) => warnings.push(warning),
            }
        }
        HookOutcome::Continue { warnings }
    }

    fn add(&mut self, table: &BTreeMap<String, Vec<String>>, dir: Option<&Path>) -> Result<()> {
        for (name, commands) in table {
            let event = HookEvent::from_name(name)?;
            for command in commands {
                self.commands.entry(event).or_default().push(HookCommand {
                    command: command.clone(),
                    dir: dir.map(Path::to_path_buf),
                });
            }
        }
        Ok(())
    }
}

/// A plugin's `hooks/hooks.toml`; empty when the plugin has none.
///
/// # Errors
/// Fails when the file exists but cannot be read or parsed.
pub(crate) fn read_hooks_file(plugin_dir: &Path) -> Result<BTreeMap<String, Vec<String>>> {
    let path = plugin_dir.join("hooks/hooks.toml");
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let text = fs::read_to_string(&path).context(format!("reading {}", path.display()))?;
    toml::from_str(&text).context(format!("parsing {}", path.display()))
}

/// Why a hook did not simply pass.
enum Stop {
    Block(String),
    Warn(String),
}

async fn write_input(
    child: &mut tokio::process::Child,
    payload: &str,
    name: &str,
) -> std::result::Result<(), Stop> {
    let Some(mut stdin) = child.stdin.take() else {
        return Ok(());
    };
    // A hook that ignores its input may exit before reading it; that closed
    // pipe is not an error of the hook.
    match stdin.write_all(payload.as_bytes()).await {
        Err(error) if error.kind() != std::io::ErrorKind::BrokenPipe => Err(Stop::Warn(format!(
            "hook {name}: writing its input failed: {error}"
        ))),
        _ => Ok(()),
    }
}

async fn run_one(hook: &HookCommand, payload: &str) -> std::result::Result<(), Stop> {
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg(&hook.command)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(dir) = &hook.dir {
        command.current_dir(dir);
    }
    let name = &hook.command;
    let mut child = command
        .spawn()
        .map_err(|error| Stop::Warn(format!("hook {name} did not start: {error}")))?;
    write_input(&mut child, payload, name).await?;
    let output = tokio::time::timeout(TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| {
            Stop::Warn(format!(
                "hook {name} was stopped after {} s",
                TIMEOUT.as_secs()
            ))
        })?
        .map_err(|error| Stop::Warn(format!("hook {name} failed: {error}")))?;
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    match output.status.code() {
        Some(0) => Ok(()),
        Some(BLOCK_EXIT_CODE) => Err(Stop::Block(stderr)),
        Some(code) => Err(Stop::Warn(format!("hook {name} exited {code}: {stderr}"))),
        None => Err(Stop::Warn(format!("hook {name} was killed by a signal"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::{Manifest, temp_dir};

    fn table(entries: &[(&str, &str)]) -> BTreeMap<String, Vec<String>> {
        let mut table = BTreeMap::new();
        for (event, command) in entries {
            table
                .entry((*event).to_string())
                .or_insert_with(Vec::new)
                .push((*command).to_string());
        }
        table
    }

    #[tokio::test]
    async fn exit_codes_follow_claude_code() {
        let config = table(&[
            ("before-tool", "echo careful >&2; exit 1"),
            (
                "before-tool",
                "grep -q rm && { echo no removing >&2; exit 2; }; exit 0",
            ),
            ("after-run", "true"),
        ]);
        let hooks = Hooks::load(&config, &[]).unwrap();
        let safe = hooks
            .run(HookEvent::BeforeTool, &serde_json::json!({"command": "ls"}))
            .await;
        let careful = "hook echo careful >&2; exit 1 exited 1: careful".to_string();
        assert_eq!(
            safe,
            HookOutcome::Continue {
                warnings: vec![careful]
            }
        );
        let risky = hooks
            .run(
                HookEvent::BeforeTool,
                &serde_json::json!({"command": "rm -rf x"}),
            )
            .await;
        assert_eq!(
            risky,
            HookOutcome::Block {
                reason: "no removing".to_string()
            }
        );
        let none = hooks.run(HookEvent::SessionStart, &Value::Null).await;
        assert_eq!(
            none,
            HookOutcome::Continue {
                warnings: Vec::new()
            }
        );
    }

    #[tokio::test]
    async fn plugin_hooks_run_in_their_folder() {
        let dir = temp_dir("hooks");
        fs::create_dir_all(dir.join("hooks")).unwrap();
        fs::write(
            dir.join("hooks/hooks.toml"),
            "after-tool = [\"test -f plugin.toml || exit 2\"]\n",
        )
        .unwrap();
        fs::write(dir.join("plugin.toml"), "").unwrap();
        let plugin = Plugin {
            name: "p".into(),
            dir: dir.clone(),
            manifest: Manifest::default(),
            enabled: true,
        };
        let hooks = Hooks::load(&BTreeMap::new(), &[plugin]).unwrap();
        let outcome = hooks.run(HookEvent::AfterTool, &Value::Null).await;
        assert_eq!(
            outcome,
            HookOutcome::Continue {
                warnings: Vec::new()
            }
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unknown_event_is_an_error() {
        let error = Hooks::load(&table(&[("before-tools", "true")]), &[]).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("unknown hook event before-tools"),
            "{error}"
        );
    }
}
