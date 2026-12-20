//! `/doctor`: checks the programs and settings Prodip relies on, so a
//! missing one is found before a tool fails on it.

use std::env;

use crate::config::Config;
use crate::sandbox::find_program;
use crate::tools::web_search;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

/// Every check, in the order `/doctor` lists them. Keys are only said to be
/// set or not; their values are never read into the result.
#[must_use]
pub fn checks(config: &Config) -> Vec<Check> {
    let mut checks = vec![
        sandbox_check(),
        Check {
            name: "sandbox".to_string(),
            ok: config.sandbox.enabled,
            detail: if config.sandbox.enabled {
                "on".to_string()
            } else {
                "off: commands run without a sandbox (sandbox.enabled)".to_string()
            },
        },
        program_check("pdftotext", &["pdftotext"], "reads PDF files"),
        program_check("pandoc", &["pandoc"], "reads Word and other documents"),
        program_check(
            "clipboard",
            CLIPBOARD_PROGRAMS,
            "copies and pastes text and screenshots",
        ),
        key_check("OpenRouter key", &config.openrouter.key_env),
    ];
    for service in &config.search.services {
        let name = format!("{} search key", web_search::name(*service));
        checks.push(key_check(&name, web_search::key_env(*service)));
    }
    checks.push(Check {
        name: "MCP servers".to_string(),
        ok: true,
        detail: format!("{} configured", config.mcp.len()),
    });
    checks
}

#[cfg(not(any(target_os = "macos", windows)))]
fn sandbox_check() -> Check {
    program_check("bubblewrap", &["bwrap"], "runs commands in the sandbox")
}

#[cfg(target_os = "macos")]
fn sandbox_check() -> Check {
    program_check(
        "sandbox-exec",
        &["sandbox-exec"],
        "runs commands in the sandbox",
    )
}

/// Windows has no sandbox; what commands need there is bash.
#[cfg(windows)]
fn sandbox_check() -> Check {
    program_check(
        "bash",
        &["bash"],
        "runs commands (Git for Windows brings it)",
    )
}

#[cfg(not(any(target_os = "macos", windows)))]
const CLIPBOARD_PROGRAMS: &[&str] = &["xclip", "wl-copy", "wl-paste"];
#[cfg(target_os = "macos")]
const CLIPBOARD_PROGRAMS: &[&str] = &["pbcopy", "pngpaste"];
#[cfg(windows)]
const CLIPBOARD_PROGRAMS: &[&str] = &["powershell"];

/// Passes when any of `programs` is in `$PATH`.
fn program_check(name: &str, programs: &[&str], purpose: &str) -> Check {
    let found: Vec<&str> = programs
        .iter()
        .copied()
        .filter(|program| find_program(program).is_some())
        .collect();
    let detail = if found.is_empty() {
        format!(
            "not found ({}); needed when Prodip {purpose}",
            programs.join(", ")
        )
    } else {
        format!("found {}", found.join(", "))
    };
    Check {
        name: name.to_string(),
        ok: !found.is_empty(),
        detail,
    }
}

fn key_check(name: &str, variable: &str) -> Check {
    let is_set = env::var_os(variable).is_some_and(|value| !value.is_empty());
    let detail = if is_set {
        format!("{variable} is set")
    } else {
        format!("{variable} is not set")
    };
    Check {
        name: name.to_string(),
        ok: is_set,
        detail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_check_is_listed_without_key_values() {
        let config = Config::default();
        let checks = checks(&config);
        let names: Vec<&str> = checks.iter().map(|check| check.name.as_str()).collect();
        #[cfg(target_os = "linux")]
        assert_eq!(names[0], "bubblewrap");
        assert!(names.contains(&"Tavily search key"));
        assert_eq!(names.last(), Some(&"MCP servers"));
        let key = checks
            .iter()
            .find(|check| check.name == "OpenRouter key")
            .unwrap();
        assert!(key.detail.starts_with("OPENROUTER_API_KEY is"));
    }

    #[test]
    fn a_missing_program_says_what_it_is_for() {
        let check = program_check("x", &["no-such-program-prodip"], "does x");
        assert!(!check.ok);
        assert!(check.detail.contains("needed when Prodip does x"));
    }
}
