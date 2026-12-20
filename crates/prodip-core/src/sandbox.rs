//! Runs `bash` inside bubblewrap (`bwrap`): the system read-only, only the
//! project, `/tmp` and chosen folders writable, secret folders hidden, an
//! environment without API keys, and a seccomp filter (decision D-012).

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use libseccomp::{ScmpAction, ScmpArgCompare, ScmpCompareOp, ScmpFilterContext, ScmpSyscall};
use tokio::process::Command;

use crate::config::SandboxConfig;
use crate::{Context, Error, Result, paths};

/// The only environment variables a sandboxed command sees.
const KEPT_VARIABLES: [&str; 5] = ["PATH", "HOME", "USER", "LANG", "TERM"];

/// The file descriptor the seccomp filter is open on when `bwrap` starts.
const SECCOMP_FD: &str = "3";

const EPERM: i32 = 1;
const AF_UNIX: u64 = 1;

/// The command that runs `script` with bash in the project, sandboxed when
/// the config says so. The caller sets the process group and kill-on-drop.
///
/// # Errors
/// Fails when the sandbox is on and `bwrap` is missing, or the seccomp
/// filter cannot be built or written.
pub fn shell_command(config: &SandboxConfig, project_dir: &Path, script: &str) -> Result<Command> {
    if !config.enabled {
        let mut command = Command::new("bash");
        command.arg("-c").arg(script).current_dir(project_dir);
        return Ok(command);
    }
    let bwrap = find_program("bwrap").context(
        "the sandbox is on but bwrap is not installed: install bubblewrap \
         (pacman -S bubblewrap, apt install bubblewrap or dnf install bubblewrap), \
         or set sandbox.enabled = false in config.toml",
    )?;
    let home = env::home_dir().context("the sandbox needs a home folder, but $HOME is not set")?;
    let filter = write_seccomp_filter()?;
    let mut command = Command::new("sh");
    // The standard library has no safe way to hand a child an extra file
    // descriptor, so sh opens the filter as fd 3 and then becomes bwrap.
    command
        .arg("-c")
        .arg(format!("exec {SECCOMP_FD}<\"$0\" && exec \"$@\""))
        .arg(filter)
        .arg(bwrap)
        .args(bwrap_args(config, project_dir, &home, script))
        .current_dir(project_dir)
        .env_clear();
    for name in KEPT_VARIABLES {
        if let Some(value) = env::var_os(name) {
            command.env(name, value);
        }
    }
    Ok(command)
}

/// A read-only system with its own `/dev`, `/proc` and an empty `/tmp`.
const SYSTEM_VIEW: [&str; 9] = [
    "--ro-bind",
    "/",
    "/",
    "--dev",
    "/dev",
    "--proc",
    "/proc",
    "--tmpfs",
    "/tmp",
];

/// The arguments after `bwrap`. Order matters: later mounts sit on top of
/// earlier ones, so `/tmp` is replaced before a project inside it is bound.
fn bwrap_args(
    config: &SandboxConfig,
    project_dir: &Path,
    home: &Path,
    script: &str,
) -> Vec<String> {
    let project = project_dir.to_string_lossy().into_owned();
    let mut args: Vec<String> = SYSTEM_VIEW.map(String::from).to_vec();
    args.extend(["--bind".to_string(), project.clone(), project.clone()]);
    for folder in &config.writable {
        let folder = expand_home(folder, home).to_string_lossy().into_owned();
        args.extend(["--bind".to_string(), folder.clone(), folder]);
    }
    for folder in &config.hidden {
        let folder = expand_home(folder, home);
        if folder.is_dir() {
            args.extend(["--tmpfs".to_string(), folder.to_string_lossy().into_owned()]);
        }
    }
    args.push("--unshare-pid".to_string());
    if !config.network {
        args.push("--unshare-net".to_string());
    }
    args.extend(
        [
            "--die-with-parent",
            "--new-session",
            "--seccomp",
            SECCOMP_FD,
        ]
        .map(String::from),
    );
    args.extend(["--chdir".to_string(), project]);
    args.extend(["bash".to_string(), "-c".to_string(), script.to_string()]);
    args
}

fn expand_home(folder: &str, home: &Path) -> PathBuf {
    if folder == "~" {
        return home.to_path_buf();
    }
    match folder.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(folder),
    }
}

/// The program's path in `$PATH`, as `which` finds it.
pub(crate) fn find_program(name: &str) -> Option<PathBuf> {
    find_in_path(&env::var_os("PATH")?, name)
}

/// The program's path in a `PATH`-style list of folders.
pub(crate) fn find_in_path(search_path: &OsStr, name: &str) -> Option<PathBuf> {
    env::split_paths(search_path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// Writes the filter beside Prodip's data and returns its path. A fresh
/// name and a rename keep a command that starts meanwhile from reading a
/// half-written file.
fn write_seccomp_filter() -> Result<PathBuf> {
    let dir = paths::data_dir()?;
    fs::create_dir_all(&dir).context(format!("creating {}", dir.display()))?;
    let path = dir.join("seccomp.bpf");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temporary = dir.join(format!("seccomp-{}-{nanos}.tmp", std::process::id()));
    fs::write(&temporary, seccomp_filter()?).context(format!("writing {}", temporary.display()))?;
    fs::rename(&temporary, &path).context(format!("moving the filter to {}", path.display()))?;
    Ok(path)
}

/// Refuses `io_uring`, which bypasses seccomp's view of system calls, and new
/// Unix sockets, which could reach the user's agents (ssh, gpg, D-Bus)
/// outside the sandbox. Everything else is allowed.
fn seccomp_filter() -> Result<Vec<u8>> {
    let mut filter =
        ScmpFilterContext::new(ScmpAction::Allow).map_err(|error| seccomp_error(&error))?;
    let refuse = ScmpAction::Errno(EPERM);
    for name in ["io_uring_setup", "io_uring_enter", "io_uring_register"] {
        let syscall = ScmpSyscall::from_name(name).map_err(|error| seccomp_error(&error))?;
        filter
            .add_rule(refuse, syscall)
            .map_err(|error| seccomp_error(&error))?;
    }
    let socket = ScmpSyscall::from_name("socket").map_err(|error| seccomp_error(&error))?;
    let unix_family = ScmpArgCompare::new(0, ScmpCompareOp::Equal, AF_UNIX);
    filter
        .add_rule_conditional(refuse, socket, &[unix_family])
        .map_err(|error| seccomp_error(&error))?;
    filter
        .export_bpf_mem()
        .map_err(|error| seccomp_error(&error))
}

fn seccomp_error(error: &libseccomp::error::SeccompError) -> Error {
    Error::new(format!("building the seccomp filter: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(network: bool, hidden: &[&str]) -> SandboxConfig {
        SandboxConfig {
            enabled: true,
            writable: vec!["~/.cargo".to_string()],
            hidden: hidden.iter().map(ToString::to_string).collect(),
            network,
        }
    }

    #[test]
    fn the_arguments_build_the_walls() {
        let home = std::env::temp_dir().join(format!("prodip-sandbox-home-{}", std::process::id()));
        fs::create_dir_all(home.join(".ssh")).unwrap();
        let args = bwrap_args(
            &config(false, &["~/.ssh", "~/.aws"]),
            Path::new("/work/app"),
            &home,
            "echo ok",
        );
        let home = home.to_string_lossy();
        let expected = format!(
            "--ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --bind /work/app /work/app \
             --bind {home}/.cargo {home}/.cargo --tmpfs {home}/.ssh --unshare-pid --unshare-net \
             --die-with-parent --new-session --seccomp 3 --chdir /work/app bash -c"
        );
        assert_eq!(args[..args.len() - 1].join(" "), expected);
        assert_eq!(args.last().unwrap(), "echo ok");
        fs::remove_dir_all(&*home).unwrap();
    }

    #[test]
    fn network_stays_on_when_allowed() {
        let args = bwrap_args(&config(true, &[]), Path::new("/w"), Path::new("/h"), "true");
        assert!(!args.contains(&"--unshare-net".to_string()));
    }

    #[tokio::test]
    async fn a_command_really_runs_inside_the_walls() {
        let Some(_) = find_program("bwrap") else {
            return;
        };
        let project =
            std::env::temp_dir().join(format!("prodip-sandbox-project-{}", std::process::id()));
        fs::create_dir_all(&project).unwrap();
        let script = "echo ok; ls -A ~/.ssh | wc -l; \
             touch inside && echo inside-written; \
             touch ~/prodip-sandbox-probe 2>/dev/null || echo outside-refused; \
             python3 -c 'import socket; socket.socket(socket.AF_UNIX)' 2>/dev/null || echo unix-refused; \
             env | cut -d= -f1 | sort | tr '\\n' ' '";
        let settings = config(true, &["~/.ssh"]);
        let output = shell_command(&settings, &project, script)
            .unwrap()
            .output()
            .await
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let lines: Vec<&str> = stdout.lines().collect();
        assert_eq!(
            lines[..5],
            [
                "ok",
                "0",
                "inside-written",
                "outside-refused",
                "unix-refused"
            ],
            "{stdout} {}",
            String::from_utf8_lossy(&output.stderr)
        );
        for name in lines[5].split_whitespace() {
            let allowed =
                KEPT_VARIABLES.contains(&name) || ["PWD", "SHLVL", "_", "OLDPWD"].contains(&name);
            assert!(allowed, "{name} leaked into the sandbox");
        }
        assert!(project.join("inside").exists());
        fs::remove_dir_all(&project).unwrap();
    }
}
