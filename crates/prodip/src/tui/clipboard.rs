//! Reading the clipboard for Ctrl+V: a picture, or else text. The system's clipboard
//! tools do the work, so no clipboard library is needed: `wl-paste` on
//! Wayland, `xclip` on X11.

use std::process::Command;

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
