//! `bash`: run a shell command, under the sandbox when it is on.

use std::fmt::Write as _;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;
use std::process::{Output, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tokio::process::Command;

use super::{cut_to_limit, required_str};
use crate::tool::{BoxFuture, Effect, Request, Tool, ToolContext, ToolOutput};
use crate::{Context, Result, sandbox, sudo};

pub struct Bash {
    pub output_limit: usize,
    pub timeout_secs: u64,
}

impl Tool for Bash {
    fn name(&self) -> &'static str {
        "bash"
    }

    fn description(&self) -> &'static str {
        "Run a bash command in the project folder. Use it for search (rg), git, builds, tests and scripts."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": { "type": "string" },
                "timeout_secs": { "type": "integer" },
            },
            "required": ["command"],
        })
    }

    fn request(&self, arguments: &Value) -> Request {
        Request {
            tool: "Bash".to_string(),
            subject: arguments
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            effect: Effect::Execute,
        }
    }

    fn run<'a>(&'a self, arguments: Value, context: &'a ToolContext) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let command = match required_str(&arguments, "command") {
                Ok(command) => command,
                Err(message) => return ToolOutput::error(message),
            };
            let timeout = arguments
                .get("timeout_secs")
                .and_then(Value::as_u64)
                .unwrap_or(self.timeout_secs);
            let output = run_command(command, context, Duration::from_secs(timeout)).await;
            let limit = self.output_limit;
            ToolOutput {
                text: cut_to_limit(
                    output.text,
                    limit,
                    "Narrow the command, or send the output to a file and read it.",
                ),
                ..output
            }
        })
    }
}

async fn run_command(command: &str, context: &ToolContext, timeout: Duration) -> ToolOutput {
    let process = if sudo::uses_sudo(command) {
        sudo::elevated_command(command, &context.project_dir)
    } else {
        sandbox::shell_command(&context.sandbox, &context.project_dir, command)
    };
    let mut process = match process {
        Ok(process) => process,
        Err(error) => return ToolOutput::error(error.to_string()),
    };
    process
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // On Windows there is no process group, so a stop ends the shell alone.
    #[cfg(unix)]
    process.process_group(0);
    let child = match process.spawn() {
        Ok(child) => child,
        Err(error) => return ToolOutput::error(format!("starting bash: {error}")),
    };
    // Dropping the future (Esc, or the timeout below) must also stop the
    // command's own children, not only the shell.
    #[cfg(unix)]
    let _group = KillGroupOnDrop(child.id());
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Err(_) => ToolOutput::error(format!(
            "stopped after {} s; pass a larger timeout_secs if it needs longer",
            timeout.as_secs()
        )),
        Ok(Err(error)) => ToolOutput::error(format!("running bash: {error}")),
        Ok(Ok(output)) => format_output(&output),
    }
}

/// Runs a `!` command, which the user typed: outside the sandbox and without
/// a time limit. It ends when bash does; what the command left running in
/// the background, such as a restarted panel, lives on.
///
/// # Errors
/// Fails when bash cannot be started or its output cannot be read.
pub async fn run_for_user(command: &str, project_dir: &Path) -> Result<ToolOutput> {
    let mut process = if sudo::uses_sudo(command) {
        sudo::elevated_command(command, project_dir)?
    } else {
        let mut bash = Command::new("bash");
        bash.arg("-c").arg(command).current_dir(project_dir);
        bash
    };
    // A file, not a pipe: reading a pipe waits for every background program
    // that still holds it.
    let (writer, mut reader) = unnamed_file()?;
    process
        .stdin(Stdio::null())
        .stdout(writer.try_clone().context("sharing the output file")?)
        .stderr(writer)
        .kill_on_drop(true);
    #[cfg(unix)]
    process.process_group(0);
    let mut child = process.spawn().context("starting bash")?;
    #[cfg(unix)]
    let mut group = KillGroupOnDrop(child.id());
    let status = child.wait().await.context("running bash")?;
    #[cfg(unix)]
    {
        group.0 = None;
    }
    let mut stdout = Vec::new();
    reader
        .read_to_end(&mut stdout)
        .context("reading the command's output")?;
    Ok(format_output(&Output {
        status,
        stdout,
        stderr: Vec::new(),
    }))
}

/// A temporary file open for writing and for reading, already removed from
/// its folder, so nothing is left behind when the command is stopped.
fn unnamed_file() -> Result<(File, File)> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("prodip-{}-{nanos}", std::process::id()));
    let writer = File::create_new(&path).context(format!("creating {}", path.display()))?;
    let reader = File::open(&path).context(format!("opening {}", path.display()))?;
    std::fs::remove_file(&path).context(format!("removing {}", path.display()))?;
    Ok((writer, reader))
}

fn format_output(output: &Output) -> ToolOutput {
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        let _ = write!(text, "\n[stderr]\n{stderr}");
    }
    let success = output.status.success();
    if !success {
        let code = output
            .status
            .code()
            .map_or("a signal".to_string(), |code| code.to_string());
        let _ = write!(text, "\n[exit {code}]");
    }
    if text.trim().is_empty() {
        text = "(no output)".to_string();
    }
    ToolOutput {
        text,
        is_error: !success,
        ..ToolOutput::default()
    }
}

/// Sends SIGTERM to the whole process group when dropped. The group id is
/// the shell's pid, because the shell was started with `process_group(0)`.
#[cfg(unix)]
struct KillGroupOnDrop(Option<u32>);

#[cfg(unix)]
impl Drop for KillGroupOnDrop {
    fn drop(&mut self) {
        let Some(pid) = self.0 else { return };
        // Best effort: the group is usually gone already when the command
        // finished normally, and then kill fails harmlessly.
        let _ = std::process::Command::new("kill")
            .args(["-TERM", &format!("-{pid}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::time::Instant;

    use super::*;

    #[tokio::test]
    async fn a_user_command_returns_while_its_background_program_runs_on() {
        let started = Instant::now();
        let output = run_for_user("echo out; echo err >&2; sleep 5 & exit 3", Path::new("/"))
            .await
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(4));
        assert_eq!(output.text, "out\nerr\n\n[exit 3]");
        assert!(output.is_error);
    }
}
