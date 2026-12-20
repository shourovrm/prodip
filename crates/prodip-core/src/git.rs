//! Runs the git command-line program, which checkpoints, auto-commit and
//! subagent worktrees use instead of a git library.

use std::path::Path;

use tokio::process::Command;

use crate::{Context, Error, Result};

/// Runs `git <args>` in `dir` with the extra environment `env`, such as
/// `GIT_DIR`; returns what it printed.
///
/// # Errors
/// Fails when git is not installed or exits with an error, with its message.
pub(crate) async fn run(dir: &Path, env: &[(&str, &Path)], args: &[&str]) -> Result<String> {
    let mut command = Command::new("git");
    command.args(args).current_dir(dir).kill_on_drop(true);
    for (name, value) in env {
        command.env(name, value);
    }
    let output = command
        .output()
        .await
        .context("running git; is it installed?")?;
    if !output.status.success() {
        return Err(Error::new(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// A new repository in `dir` with a committer identity, for tests.
#[cfg(test)]
pub(crate) async fn init_test_repository(dir: &Path) {
    for args in [
        ["init", "--quiet", "."],
        ["config", "user.email", "t@example.com"],
        ["config", "user.name", "T"],
    ] {
        run(dir, &[], &args).await.unwrap();
    }
}

/// Whether `dir` is inside a git repository of the user's.
pub(crate) async fn is_repository(dir: &Path) -> bool {
    run(dir, &[], &["rev-parse", "--is-inside-work-tree"])
        .await
        .is_ok_and(|answer| answer.trim() == "true")
}
