//! The clipboard: Ctrl+V reads a picture or else text, and a mouse
//! selection is copied into it. The system's clipboard tools do the work, so
//! no clipboard library is needed: `wl-paste` and `wl-copy` on Wayland,
//! `xclip` on X11, `pbcopy`, `pbpaste` and `pngpaste` on macOS, and
//! PowerShell on Windows.

use std::io::Write;
use std::process::{Command, Stdio};

#[derive(Clone, Copy)]
enum Use {
    Copy,
    PastePicture,
    PasteText,
}

type Program = (&'static str, &'static [&'static str]);

#[cfg(all(unix, not(target_os = "macos")))]
fn program(purpose: Use) -> Program {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    match (purpose, wayland) {
        (Use::Copy, true) => ("wl-copy", &[]),
        (Use::Copy, false) => ("xclip", &["-selection", "clipboard", "-in"]),
        (Use::PastePicture, true) => ("wl-paste", &["--type", "image/png"]),
        (Use::PastePicture, false) => (
            "xclip",
            &["-selection", "clipboard", "-target", "image/png", "-out"],
        ),
        (Use::PasteText, true) => ("wl-paste", &["--no-newline"]),
        (Use::PasteText, false) => ("xclip", &["-selection", "clipboard", "-out"]),
    }
}

#[cfg(target_os = "macos")]
fn program(purpose: Use) -> Program {
    match purpose {
        Use::Copy => ("pbcopy", &[]),
        // macOS has no built-in tool that prints the clipboard's picture.
        Use::PastePicture => ("pngpaste", &["-"]),
        Use::PasteText => ("pbpaste", &[]),
    }
}

#[cfg(windows)]
fn program(purpose: Use) -> Program {
    match purpose {
        Use::Copy => (
            "powershell",
            &["-NoProfile", "-Command", "$input | Set-Clipboard"],
        ),
        Use::PastePicture => (
            "powershell",
            &[
                "-NoProfile",
                "-Command",
                "Add-Type -AssemblyName System.Windows.Forms; \
                 $picture = [Windows.Forms.Clipboard]::GetImage(); \
                 if ($picture) { $stream = New-Object IO.MemoryStream; \
                 $picture.Save($stream, [Drawing.Imaging.ImageFormat]::Png); \
                 [Console]::OpenStandardOutput().Write($stream.ToArray(), 0, $stream.Length) }",
            ],
        ),
        Use::PasteText => (
            "powershell",
            &["-NoProfile", "-Command", "Get-Clipboard -Raw"],
        ),
    }
}

/// Puts text in the clipboard.
///
/// # Errors
/// Says why it could not: no clipboard tool, or the tool failed.
pub fn copy(text: &str) -> Result<(), String> {
    let (program, arguments) = program(Use::Copy);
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
    // The Linux tools fork a helper that serves the clipboard and exit once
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
    let (program, arguments) = program(Use::PastePicture);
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
    let (program, arguments) = program(Use::PasteText);
    let output = Command::new(program)
        .args(arguments)
        .output()
        .map_err(|error| format!("{program} is needed to paste: {error}"))?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err("the clipboard is empty".to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
