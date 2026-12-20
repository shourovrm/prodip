//! Where Prodip keeps its files, following the XDG base directory convention.

use std::env;
use std::path::PathBuf;

use crate::{Context, Result};

/// `~/.config/prodip`, or `$XDG_CONFIG_HOME/prodip`.
///
/// # Errors
/// Fails when neither the XDG variable nor a home folder is known.
pub fn config_dir() -> Result<PathBuf> {
    xdg_dir("XDG_CONFIG_HOME", ".config")
}

/// `~/.local/share/prodip`, or `$XDG_DATA_HOME/prodip`.
///
/// # Errors
/// Fails when neither the XDG variable nor a home folder is known.
pub fn data_dir() -> Result<PathBuf> {
    xdg_dir("XDG_DATA_HOME", ".local/share")
}

/// `$XDG_RUNTIME_DIR/prodip` for sockets and helper scripts that live only
/// while the user is logged in, else `<data_dir>/run`.
///
/// # Errors
/// Fails when neither `$XDG_RUNTIME_DIR`, `$XDG_DATA_HOME` nor a home folder is known.
pub fn runtime_dir() -> Result<PathBuf> {
    if let Some(dir) = env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
        return Ok(PathBuf::from(dir).join("prodip"));
    }
    Ok(data_dir()?.join("run"))
}

fn xdg_dir(variable: &str, fallback_under_home: &str) -> Result<PathBuf> {
    if let Some(dir) = env::var_os(variable).filter(|dir| !dir.is_empty()) {
        return Ok(PathBuf::from(dir).join("prodip"));
    }
    // home_dir reads $HOME, or the user profile on Windows.
    let home = env::home_dir().context("neither $XDG_* nor a home folder is known")?;
    Ok(home.join(fallback_under_home).join("prodip"))
}
