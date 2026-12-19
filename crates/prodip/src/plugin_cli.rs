//! `prodip plugin ...`: install, update, remove, enable, disable and list
//! plugins. Installing shows what a plugin contains and asks first, because
//! hooks run commands.

use std::io::Write;

use prodip_core::plugins::{self, manage};
use prodip_core::{Error, Result};

const USAGE: &str = "usage: prodip plugin add <git-url> | update [name] | remove <name> | enable <name> | disable <name> | list";

/// Runs one plugin command, given the words after `plugin`.
///
/// # Errors
/// Fails on an unknown command or when git or the file system fails.
pub fn run(words: &[String]) -> Result<()> {
    let plugins_dir = plugins::user_plugins_dir()?;
    let name = words.get(1).map(String::as_str);
    match (words.first().map(String::as_str), name) {
        (Some("add"), Some(url)) => add(&plugins_dir, url),
        (Some("update"), name) => {
            print_lines(&manage::update(&plugins_dir, name)?);
            Ok(())
        }
        (Some("remove"), Some(name)) => manage::remove(&plugins_dir, name),
        (Some("enable"), Some(name)) => manage::set_enabled(&plugins_dir, name, true),
        (Some("disable"), Some(name)) => manage::set_enabled(&plugins_dir, name, false),
        (Some("list"), None) => list(&plugins_dir),
        _ => Err(Error::new(USAGE)),
    }
}

fn add(plugins_dir: &std::path::Path, url: &str) -> Result<()> {
    let staged = manage::stage(plugins_dir, url)?;
    print_summary(&staged.summary);
    print!("Install it? [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if !answer.trim().eq_ignore_ascii_case("y") {
        println!("not installed");
        return Ok(());
    }
    println!("{}", staged.install()?);
    Ok(())
}

fn print_summary(summary: &manage::PluginSummary) {
    println!("Plugin {}:", summary.name);
    let parts = [
        ("skills", &summary.skills),
        ("commands", &summary.commands),
        ("hooks (run commands on events)", &summary.hook_events),
        ("MCP servers (programs it starts)", &summary.mcp_servers),
    ];
    for (label, names) in parts {
        if !names.is_empty() {
            println!("  {label}: {}", names.join(", "));
        }
    }
}

fn list(plugins_dir: &std::path::Path) -> Result<()> {
    for plugin in manage::list(plugins_dir)? {
        let state = if plugin.enabled { "" } else { " (disabled)" };
        let commit = plugin.commit.as_deref().map_or(String::new(), |commit| {
            format!(" @ {}", &commit[..commit.len().min(8)])
        });
        println!("{}{commit}{state}", plugin.name);
    }
    Ok(())
}

fn print_lines(lines: &[String]) {
    for line in lines {
        println!("{line}");
    }
}
