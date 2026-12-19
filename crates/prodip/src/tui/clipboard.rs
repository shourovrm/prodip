//! The clipboard: Ctrl+V reads a picture or else text, and a mouse
//! selection is copied into it. The system's clipboard tools do the work, so
//! no clipboard library is needed: `wl-paste` and `wl-copy` on Wayland,
//! `xclip` on X11.

use std::io::Write;
use std::process::{Command, Stdio};

/// Puts text in the clipboard.
///
/// # Errors
/// Says why it could not: no clipboard tool, or the tool failed.
pub fn copy(text: &str) -> Result<(), String> {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let (program, arguments): (&str, &[&str]) = if wayland {
        ("wl-copy", &[])
    } else {
        ("xclip", &["-selection", "clipboard", "-in"])
    };
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("{program} is needed to copy: {error}"))?;
    if let Some(mut input) = child.stdin.take() {
        input
            .write_all(text.as_bytes())
            .map_err(|error| format!("writing to {program}: {error}"))?;
    }
    // Both tools fork a helper that serves the clipboard and exit once
    // their input is closed, so this wait is short.
    let status = child
        .wait()
        .map_err(|error| format!("waiting for {program}: {error}"))?;
    if !status.success() {
        return Err(format!("{program} failed: {status}"));
    }
    Ok(())
}

/// The clipboard's picture as PNG bytes.
///
/// # Errors
/// Says why there is no picture: no clipboard tool, or no picture in it.
pub fn image() -> Result<Vec<u8>, String> {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let (program, arguments): (&str, &[&str]) = if wayland {
        ("wl-paste", &["--type", "image/png"])
    } else {
        (
            "xclip",
            &["-selection", "clipboard", "-target", "image/png", "-out"],
        )
    };
    let output = Command::new(program)
        .args(arguments)
        .output()
        .map_err(|error| format!("{program} is needed to paste pictures: {error}"))?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err("there is no picture in the clipboard".to_string());
    }
    Ok(output.stdout)
}

/// The clipboard's text.
///
/// # Errors
/// Says why there is no text: no clipboard tool, or an empty clipboard.
pub fn text() -> Result<String, String> {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let (program, arguments): (&str, &[&str]) = if wayland {
        ("wl-paste", &["--no-newline"])
    } else {
        ("xclip", &["-selection", "clipboard", "-out"])
    };
    let output = Command::new(program)
        .args(arguments)
        .output()
        .map_err(|error| format!("{program} is needed to paste: {error}"))?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err("the clipboard is empty".to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
