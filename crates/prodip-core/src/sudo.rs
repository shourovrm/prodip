//! Commands that use `sudo` run outside the sandbox, whose
//! `no_new_privs` would stop sudo, and get the password from a dialog of
//! the desktop, since the terminal belongs to Prodip's screen. On Linux
//! sudo is given an askpass program (`sudo -A`), else `pkexec` stands in;
//! macOS asks through `osascript`, Windows through `Start-Process -Verb RunAs`.
//! Every such command has asked the user in Prodip first: sudo is on the
//! dangerous list.

use std::path::Path;

use tokio::process::Command;

use crate::Result;
use crate::dangerous::program_and_arguments;
use crate::permissions::command_segments;

/// Whether any command chained or nested in `command` runs `sudo`.
#[must_use]
pub fn uses_sudo(command: &str) -> bool {
    command_segments(command)
        .into_iter()
        .any(|segment| program_and_arguments(segment).first() == Some(&"sudo"))
}

/// The process that runs `command`, which uses sudo, in the project with a
/// password dialog. The caller sets the pipes and process group.
///
/// # Errors
/// Fails when no password dialog is installed, or the zenity wrapper
/// cannot be written.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn elevated_command(command: &str, project_dir: &Path) -> Result<Command> {
    let search_path = std::env::var_os("PATH").unwrap_or_default();
    let helper =
        password_helper(&search_path, Path::new("/usr/lib/ssh/ssh-askpass")).ok_or_else(|| {
            crate::Error::new(
                "sudo needs a password dialog: install ksshaskpass, zenity or polkit (for pkexec)",
            )
        })?;
    let askpass = match &helper {
        PasswordHelper::Askpass(program) => Some(program.clone()),
        PasswordHelper::Zenity(zenity) => Some(write_zenity_wrapper(zenity)?),
        PasswordHelper::Pkexec => None,
    };
    let mut process = Command::new("bash");
    process
        .arg("-c")
        .arg(script_for(&helper, command))
        .current_dir(project_dir);
    if let Some(askpass) = askpass {
        process.env("SUDO_ASKPASS", askpass);
    }
    Ok(process)
}

/// macOS: the whole command runs as root after the system's password dialog.
///
/// # Errors
/// Never; the `Result` matches the other systems.
#[cfg(target_os = "macos")]
pub fn elevated_command(command: &str, project_dir: &Path) -> Result<Command> {
    let script = format!(
        "cd {} && {command}",
        crate::tools::shell_quote(&project_dir.to_string_lossy())
    );
    let mut process = Command::new("osascript");
    process.arg("-e").arg(format!(
        "do shell script {} with administrator privileges",
        applescript_string(&script)
    ));
    Ok(process)
}

/// Windows: Windows 11's own `sudo` when it is on `PATH`, else an elevated
/// bash through the UAC dialog; that window's output does not come back.
///
/// # Errors
/// Never; the `Result` matches the other systems.
#[cfg(windows)]
pub fn elevated_command(command: &str, project_dir: &Path) -> Result<Command> {
    let mut process;
    if crate::sandbox::find_program("sudo.exe").is_some() {
        process = Command::new("bash");
        process.arg("-c").arg(command);
    } else {
        process = Command::new("powershell");
        process.args(["-NoProfile", "-Command"]).arg(format!(
            "Start-Process -FilePath bash -ArgumentList '-c',{} -Verb RunAs -Wait",
            powershell_string(command)
        ));
    }
    process.current_dir(project_dir);
    Ok(process)
}

/// What gives sudo its password on Linux.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
#[derive(Debug, Clone, PartialEq, Eq)]
enum PasswordHelper {
    /// A program that prints the password, for `SUDO_ASKPASS`.
    Askpass(std::path::PathBuf),
    /// zenity, which needs a wrapper to act as an askpass program.
    Zenity(std::path::PathBuf),
    /// polkit's `pkexec` runs the command instead of sudo.
    Pkexec,
}

/// The first of ksshaskpass, ssh-askpass, `fixed_askpass`
/// (`/usr/lib/ssh/ssh-askpass`), zenity and pkexec that exists.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn password_helper(search_path: &std::ffi::OsStr, fixed_askpass: &Path) -> Option<PasswordHelper> {
    use crate::sandbox::find_in_path;
    let askpass = find_in_path(search_path, "ksshaskpass")
        .or_else(|| find_in_path(search_path, "ssh-askpass"))
        .or_else(|| fixed_askpass.is_file().then(|| fixed_askpass.to_path_buf()));
    if let Some(program) = askpass {
        return Some(PasswordHelper::Askpass(program));
    }
    if let Some(zenity) = find_in_path(search_path, "zenity") {
        return Some(PasswordHelper::Zenity(zenity));
    }
    find_in_path(search_path, "pkexec").map(|_| PasswordHelper::Pkexec)
}

/// The command with `sudo` turned into `sudo -A`, or into `pkexec`, by a
/// shell function, so the command's own text is left as it is.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn script_for(helper: &PasswordHelper, command: &str) -> String {
    let replacement = match helper {
        PasswordHelper::Pkexec => "pkexec",
        PasswordHelper::Askpass(_) | PasswordHelper::Zenity(_) => "command sudo -A",
    };
    format!("sudo() {{ {replacement} \"$@\"; }}\n{command}")
}

/// A private script in the runtime folder that asks for the password with
/// zenity and prints it, as `SUDO_ASKPASS` expects.
#[cfg(all(unix, not(target_os = "macos")))]
fn write_zenity_wrapper(zenity: &Path) -> Result<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    use crate::Context;
    let dir = crate::paths::runtime_dir()?;
    std::fs::create_dir_all(&dir).context(format!("creating {}", dir.display()))?;
    let path = dir.join("zenity-askpass");
    let script = format!(
        "#!/bin/sh\nexec {} --password --title='Prodip: password for sudo'\n",
        crate::tools::shell_quote(&zenity.to_string_lossy())
    );
    std::fs::write(&path, script).context(format!("writing {}", path.display()))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
        .context(format!("making {} executable", path.display()))?;
    Ok(path)
}

/// An `AppleScript` string literal: quotes and backslashes escaped.
#[cfg(any(target_os = "macos", test))]
fn applescript_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// A `PowerShell` single-quoted string: each `'` doubled.
#[cfg(any(windows, test))]
fn powershell_string(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn sudo_is_found_in_any_segment() {
        assert!(uses_sudo("sudo pacman -S rg"));
        assert!(uses_sudo("make && sudo make install"));
        assert!(uses_sudo("echo $(sudo id)"));
        assert!(!uses_sudo("echo sudo"));
        assert!(!uses_sudo("cargo build"));
    }

    #[test]
    fn sudo_becomes_askpass_or_pkexec_without_touching_the_command() {
        let command = "make && sudo make install 'a b'";
        let askpass = script_for(&PasswordHelper::Askpass(PathBuf::from("/a")), command);
        assert_eq!(
            askpass,
            "sudo() { command sudo -A \"$@\"; }\nmake && sudo make install 'a b'"
        );
        let pkexec = script_for(&PasswordHelper::Pkexec, command);
        assert!(pkexec.starts_with("sudo() { pkexec \"$@\"; }\n"));
    }

    #[test]
    fn the_first_installed_password_helper_is_chosen() {
        let dir = std::env::temp_dir().join(format!("prodip-sudo-path-{}", std::process::id()));
        let (first, second) = (dir.join("first"), dir.join("second"));
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        let search_path: OsString = std::env::join_paths([&first, &second]).unwrap();
        let fixed = dir.join("ssh-askpass-fixed");
        let chosen = || password_helper(&search_path, &fixed);
        assert_eq!(chosen(), None);
        fs::write(second.join("pkexec"), "").unwrap();
        assert_eq!(chosen(), Some(PasswordHelper::Pkexec));
        fs::write(first.join("zenity"), "").unwrap();
        assert_eq!(chosen(), Some(PasswordHelper::Zenity(first.join("zenity"))));
        fs::write(&fixed, "").unwrap();
        assert_eq!(chosen(), Some(PasswordHelper::Askpass(fixed.clone())));
        fs::write(second.join("ssh-askpass"), "").unwrap();
        assert_eq!(
            chosen(),
            Some(PasswordHelper::Askpass(second.join("ssh-askpass")))
        );
        fs::write(second.join("ksshaskpass"), "").unwrap();
        assert_eq!(
            chosen(),
            Some(PasswordHelper::Askpass(second.join("ksshaskpass")))
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn strings_are_escaped_for_applescript_and_powershell() {
        assert_eq!(applescript_string(r#"echo "a\b""#), r#""echo \"a\\b\"""#);
        assert_eq!(powershell_string("it's"), "'it''s'");
    }
}
