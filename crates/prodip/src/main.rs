//! The `prodip` command.
//!
//! - `prodip`             the interactive interface, a new session
//! - `prodip -c`          the interface, continuing this folder's last session
//! - `prodip "question"`  one run without the interface; the answer goes to stdout
//! - `prodip plugin ...`  manage plugins
//! - `prodip update`      replace this binary with the newest signed release

mod banner;
mod headless;
mod plugin_cli;
mod setup;
mod tui;

use std::process::ExitCode;

use prodip_core::agent::Event;
use prodip_core::{Result, config, update};
use tokio::sync::mpsc;

use setup::SessionChoice;

/// Where releases are published, and the minisign key they are signed with.
/// The key is filled in when the first release is made.
const RELEASES: &str = "https://github.com/shourovrm/prodip/releases/latest/download";
const RELEASE_PUBLIC_KEY: &str = "RWQJ8Bno/LImiDc6bFXZ4dOHFmK12H6eGxZsf3luaJp0tcUaSn3E/SSh";

/// This system's binary in each release; `install.sh` and `install.ps1`
/// pick the same names.
const ASSET: &str = if cfg!(windows) {
    "prodip-x86_64-windows.exe"
} else if cfg!(target_os = "macos") {
    "prodip-universal-macos"
} else if cfg!(target_arch = "aarch64") {
    "prodip-aarch64-linux"
} else {
    "prodip-x86_64-linux"
};

const HELP: &str = "usage: prodip [-c] | prodip \"question\" | prodip plugin ... | prodip update | prodip --version";

#[tokio::main]
async fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    match run(&words).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("prodip: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(words: &[String]) -> Result<()> {
    match words.first().map(String::as_str) {
        None => interactive(SessionChoice::New).await,
        Some("-c" | "--continue") if words.len() == 1 => {
            interactive(SessionChoice::ContinueLatest).await
        }
        Some("-h" | "--help") => {
            println!("{HELP}");
            Ok(())
        }
        Some("-V" | "--version") => {
            println!("prodip {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("plugin") => plugin_cli::run(&words[1..]),
        Some("update") if words.len() == 1 => self_update().await,
        Some(_) => headless_run(words.join(" ")).await,
    }
}

async fn interactive(choice: SessionChoice) -> Result<()> {
    let project_dir = std::env::current_dir()?;
    let mut trusted = config::is_trusted(&project_dir)?;
    if !trusted && setup::has_project_settings(&project_dir) {
        trusted = setup::ask_trust(&project_dir)?;
    }
    let (sender, events) = mpsc::unbounded_channel::<Event>();
    let started = setup::start(&project_dir, trusted, &sender, choice).await?;
    let width = crossterm::terminal::size().map_or(80, |(width, _)| width);
    let mut banner = banner::lines(
        &banner::BannerInfo {
            model: &started.agent.model,
            folder: &home_relative(&project_dir),
            prompt_tokens: started.agent.estimated_prompt_tokens(),
        },
        width,
    );
    banner.push(tui::text::Line::default());
    let (peers, peer_events, peer_notice) = tui::Peers::start(
        std::sync::Arc::clone(&started.agent.inbox),
        started.snapshot,
    );
    for notice in started.notices.iter().chain(&peer_notice) {
        banner.push(tui::text::Line::plain(notice));
    }
    let app = tui::App {
        agent: started.agent,
        events_sender: sender,
        events,
        commands: started.commands,
        banner,
        peers,
        peer_events,
        providers_entry: String::new(),
    };
    tui::run(app).await?;
    Ok(())
}

async fn headless_run(question: String) -> Result<()> {
    let project_dir = std::env::current_dir()?;
    let trusted = config::is_trusted(&project_dir)?;
    let (sender, events) = mpsc::unbounded_channel::<Event>();
    let mut started = setup::start(&project_dir, trusted, &sender, SessionChoice::New).await?;
    for notice in &started.notices {
        eprintln!("{notice}");
    }
    headless::run(&mut started.agent, &sender, events, question).await
}

async fn self_update() -> Result<()> {
    if RELEASES.is_empty() || RELEASE_PUBLIC_KEY.is_empty() {
        return Err(prodip_core::Error::new(
            "no release has been published yet, so there is nothing to update to",
        ));
    }
    let source = update::Source {
        binary_url: format!("{RELEASES}/{ASSET}"),
        signature_url: format!("{RELEASES}/{ASSET}.minisig"),
        public_key: RELEASE_PUBLIC_KEY.to_string(),
    };
    let message = update::update(&source, &std::env::current_exe()?).await?;
    println!("{message}");
    Ok(())
}

/// `/home/rms/repos/x` becomes `~/repos/x`.
fn home_relative(path: &std::path::Path) -> String {
    let Some(home) = std::env::home_dir() else {
        return path.display().to_string();
    };
    match path.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}
