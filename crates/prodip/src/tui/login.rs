//! `/login`, `/logout` and `/provider`: signing in to a provider and
//! moving the conversation to it. A browser sign-in is waited for here,
//! with Esc to cancel; an API key is typed or pasted into a window that
//! shows only dots. The switch lasts for this session, as `/model` does;
//! `provider` in config.toml sets the one a new session starts with.

use std::io;
use std::sync::Arc;

use crossterm::event::{Event as TerminalEvent, KeyCode, KeyEventKind, KeyModifiers};
use prodip_core::client::Client;
use prodip_core::credentials::{self, Credential, Credentials};
use prodip_core::providers::{self, PROVIDERS, Provider, SignIn};
use prodip_core::{anonrouter, login};
use tokio::sync::mpsc::UnboundedReceiver;

use super::clipboard;
use super::picker::{Picker, PickerItem};
use super::transcript::Item;
use super::view::{Purpose, Ui, Window};
use super::{App, Next};

/// `/login`: every provider, with how it signs in and whether a key is there.
pub fn open_login_list(ui: &mut Ui) {
    let Some(saved) = saved_logins(ui) else {
        return;
    };
    let items = PROVIDERS
        .iter()
        .map(|provider| item(provider, &saved, &ui.config.provider))
        .collect();
    ui.window = Some(Window::Picker(
        Picker::single("Log in to", items),
        Purpose::Login,
    ));
}

/// `/provider`: the providers with a saved login or a key in the environment.
pub fn open_provider_list(ui: &mut Ui) {
    let Some(saved) = saved_logins(ui) else {
        return;
    };
    let items = usable_providers(&saved)
        .into_iter()
        .map(|provider| item(provider, &saved, &ui.config.provider))
        .collect();
    ui.window = Some(Window::Picker(
        Picker::single("Provider", items),
        Purpose::Provider,
    ));
}

/// `/logout`: the saved logins.
pub fn open_logout_list(ui: &mut Ui) {
    let Some(saved) = saved_logins(ui) else {
        return;
    };
    let items: Vec<PickerItem> = PROVIDERS
        .iter()
        .filter(|provider| saved.logins.contains_key(provider.id))
        .map(|provider| item(provider, &saved, &ui.config.provider))
        .collect();
    if items.is_empty() {
        ui.flash("No saved logins; keys from the environment stay where they are");
        return;
    }
    ui.window = Some(Window::Picker(
        Picker::single("Log out of", items),
        Purpose::Logout,
    ));
}

/// The providers with a saved login or a key in the environment.
pub fn usable_providers(saved: &Credentials) -> Vec<&'static Provider> {
    PROVIDERS
        .iter()
        .filter(|provider| saved.logins.contains_key(provider.id) || env_has_key(provider))
        .collect()
}

pub fn saved_logins(ui: &mut Ui) -> Option<Credentials> {
    let loaded = credentials::path().and_then(|path| Credentials::load(&path));
    match loaded {
        Ok(saved) => Some(saved),
        Err(error) => {
            ui.transcript
                .push(Item::Error(format!("could not read the logins: {error}")));
            None
        }
    }
}

fn item(provider: &Provider, saved: &Credentials, current: &str) -> PickerItem {
    let mut parts = Vec::new();
    if provider.id == current {
        parts.push("in use".to_string());
    }
    if saved.logins.contains_key(provider.id) {
        parts.push("logged in".to_string());
    } else if env_has_key(provider) {
        parts.push(format!("key in ${}", provider.key_env));
    }
    parts.push(match provider.sign_in {
        SignIn::Browser => "browser sign-in".to_string(),
        SignIn::ApiKey => "API key".to_string(),
    });
    PickerItem {
        key: provider.id.to_string(),
        label: provider.name.to_string(),
        detail: parts.join(" · "),
    }
}

fn env_has_key(provider: &Provider) -> bool {
    std::env::var(provider.key_env).is_ok_and(|key| !key.is_empty())
}

/// Enter in `/login`: a browser sign-in, or the window for a key.
pub fn picked_login(ui: &mut Ui, provider_id: &str) -> Next {
    let Some(provider) = providers::find(provider_id) else {
        return Next::Wait;
    };
    match provider.sign_in {
        SignIn::Browser => Next::SignIn(provider),
        SignIn::ApiKey => {
            ui.window = Some(Window::KeyEntry {
                provider,
                key: String::new(),
            });
            Next::Wait
        }
    }
}

/// Enter in `/provider`: moves the conversation, then offers its models.
pub fn picked_provider(app: &mut App, ui: &mut Ui, provider_id: &str) -> Next {
    let Some(provider) = providers::find(provider_id) else {
        return Next::Wait;
    };
    if !use_provider(app, ui, provider) {
        return Next::Wait;
    }
    Next::OpenModels(Purpose::Model)
}

/// Enter in `/logout`. Logging out of the provider in use falls back to
/// its environment key; without one, this session keeps the key it has.
pub fn picked_logout(app: &mut App, ui: &mut Ui, provider_id: &str) {
    let Some(provider) = providers::find(provider_id) else {
        return;
    };
    let mut removed = credentials::remove_login(provider.id);
    // The management key goes with the chat key it belongs to.
    if provider.id == providers::ANONROUTER && removed.is_ok() {
        removed = credentials::remove_login(anonrouter::MANAGEMENT_LOGIN);
    }
    if let Err(error) = removed {
        ui.transcript
            .push(Item::Error(format!("could not log out: {error}")));
        return;
    }
    ui.flash(&format!("Logged out of {}", provider.name));
    if provider.id != ui.config.provider {
        return;
    }
    match Client::for_provider(provider.id, &ui.config) {
        Ok(client) => app.agent.client = client,
        Err(_) => ui.transcript.push(Item::Notice(format!(
            "This session keeps its {} key until you choose another provider with /provider.",
            provider.name
        ))),
    }
}

/// Enter in the key window: saves the key and moves to the provider.
pub fn save_key(app: &mut App, ui: &mut Ui) -> Next {
    let Some(Window::KeyEntry { provider, key }) = ui.window.take() else {
        return Next::Wait;
    };
    let key = key.trim().to_string();
    if key.is_empty() {
        ui.flash("No key typed; /login to try again");
        return Next::Wait;
    }
    if provider.id == providers::ANONROUTER && anonrouter::is_management_key(&key) {
        save_management_key(ui, key);
        return Next::Wait;
    }
    signed_in(app, ui, provider, Credential::ApiKey { key })
}

/// An `AnonRouter` management key only reads the balance, so it is kept
/// beside the chat key and the provider stays as it is.
fn save_management_key(ui: &mut Ui, key: String) {
    match credentials::save_login(anonrouter::MANAGEMENT_LOGIN, Credential::ApiKey { key }) {
        Ok(()) => ui.transcript.push(Item::Notice(
            "Saved the AnonRouter management key; the balance shows in the footer after the next answer.".to_string(),
        )),
        Err(error) => ui
            .transcript
            .push(Item::Error(format!("could not save the management key: {error}"))),
    }
}

/// Opens the provider's page and waits for the browser, or for Esc.
///
/// # Errors
/// Fails only when the screen cannot be drawn.
pub async fn browser_sign_in(
    app: &mut App,
    ui: &mut Ui,
    terminal_events: &mut UnboundedReceiver<TerminalEvent>,
    provider: &'static Provider,
) -> io::Result<Next> {
    let sign_in = match login::start(provider.id).await {
        Ok(sign_in) => sign_in,
        Err(error) => {
            ui.transcript
                .push(Item::Error(format!("could not start the sign-in: {error}")));
            return Ok(Next::Wait);
        }
    };
    ui.transcript.push(Item::Notice(format!(
        "Sign in to {} in the browser that opened, or open this address:\n{}",
        provider.name, sign_in.url
    )));
    let url = sign_in.url.clone();
    if let Err(error) = login::open_browser(&url) {
        ui.transcript.push(Item::Error(error.to_string()));
    }
    ui.hint = Some("Ctrl+X copies the address · Esc cancels".to_string());
    ui.draw()?;
    let waited = wait_unless_cancelled(ui, terminal_events, &url, sign_in.finish()).await;
    ui.hint = None;
    let Some(result) = waited? else {
        ui.transcript
            .push(Item::Notice("Sign-in cancelled.".to_string()));
        return Ok(Next::Wait);
    };
    match result {
        Ok(credential) => Ok(signed_in(app, ui, provider, credential)),
        Err(error) => {
            ui.transcript
                .push(Item::Error(format!("the sign-in failed: {error}")));
            Ok(Next::Wait)
        }
    }
}

/// The sign-in's result, or None when Esc or Ctrl+C came first. Ctrl+X
/// copies `url`, which the screen cannot let the terminal select; the
/// screen follows resizes meanwhile.
async fn wait_unless_cancelled(
    ui: &mut Ui,
    terminal_events: &mut UnboundedReceiver<TerminalEvent>,
    url: &str,
    finish: impl Future<Output = prodip_core::Result<Credential>>,
) -> io::Result<Option<prodip_core::Result<Credential>>> {
    tokio::pin!(finish);
    loop {
        tokio::select! {
            result = &mut finish => return Ok(Some(result)),
            Some(terminal_event) = terminal_events.recv() => {
                if cancels(&terminal_event) {
                    return Ok(None);
                }
                if is_control(&terminal_event, 'x') {
                    copy_address(ui, url)?;
                }
                if let TerminalEvent::Resize(width, height) = terminal_event {
                    ui.size = (width, height);
                    ui.screen.invalidate();
                    ui.draw()?;
                }
            }
        }
    }
}

fn cancels(terminal_event: &TerminalEvent) -> bool {
    let escape = matches!(terminal_event, TerminalEvent::Key(key)
        if key.kind == KeyEventKind::Press && key.code == KeyCode::Esc);
    escape || is_control(terminal_event, 'c')
}

fn is_control(terminal_event: &TerminalEvent, letter: char) -> bool {
    let TerminalEvent::Key(key) = terminal_event else {
        return false;
    };
    key.kind == KeyEventKind::Press
        && key.code == KeyCode::Char(letter)
        && key.modifiers.contains(KeyModifiers::CONTROL)
}

fn copy_address(ui: &mut Ui, url: &str) -> io::Result<()> {
    match clipboard::copy(url) {
        Ok(()) => ui.flash("address copied"),
        Err(error) => ui
            .transcript
            .push(Item::Error(format!("could not copy the address: {error}"))),
    }
    ui.draw()
}

/// Saves a new login, moves to its provider, and offers its models.
fn signed_in(
    app: &mut App,
    ui: &mut Ui,
    provider: &'static Provider,
    credential: Credential,
) -> Next {
    if let Err(error) = credentials::save_login(provider.id, credential) {
        ui.transcript
            .push(Item::Error(format!("could not save the login: {error}")));
        return Next::Wait;
    }
    if !use_provider(app, ui, provider) {
        return Next::Wait;
    }
    ui.transcript
        .push(Item::Notice(format!("Logged in to {}.", provider.name)));
    Next::OpenModels(Purpose::Model)
}

/// Makes `provider` the conversation's provider for this session. The
/// model stays until one is picked from the list that follows.
pub fn use_provider(app: &mut App, ui: &mut Ui, provider: &'static Provider) -> bool {
    let client = match Client::for_provider(provider.id, &ui.config) {
        Ok(client) => client,
        Err(error) => {
            ui.transcript.push(Item::Error(error.to_string()));
            return false;
        }
    };
    ui.config.provider = provider.id.to_string();
    app.agent.config = Arc::new(ui.config.clone());
    app.agent.client = client;
    app.agent.context_window = None;
    ui.context_window = None;
    ui.flash(&format!("provider: {}", provider.name));
    true
}
