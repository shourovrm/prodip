//! Commands typed with a leading `/`. Built-in ones manage the session and
//! open windows; any other name is looked up among the user's and plugins'
//! commands, whose text is sent to the model as a message.

use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::sync::Arc;
use std::time::SystemTime;

use prodip_core::client::Client;
use prodip_core::config::{self, Value};
use prodip_core::message::Message;
use prodip_core::models::{self, ModelInfo, ModelProvider};
use prodip_core::providers::{self, Provider};
use prodip_core::session::{self, Session};
use prodip_core::{memory, permissions, prompt};

use super::dashboard::{self, Board};
use super::picker::{Picker, PickerItem};
use super::reports;
use super::settings::Panel;
use super::text::Line;
use super::transcript::Item;
use super::turn::show_history;
use super::view::{Purpose, Ui, Window, mode_name};
use super::{App, Next, clipboard, login, rewind};
use crate::setup;

/// Every command for suggestions: built-in ones, then the user's and plugins'.
pub fn commands(app: &App) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = reports::BUILT_IN
        .iter()
        .map(|(name, about)| ((*name).to_string(), (*about).to_string()))
        .collect();
    all.extend(
        app.commands
            .iter()
            .map(|command| (command.name.clone(), command.description.clone())),
    );
    all
}

pub fn run(app: &mut App, ui: &mut Ui, line: &str) -> Next {
    let (name, arguments) = line[1..].split_once(' ').unwrap_or((&line[1..], ""));
    let arguments = arguments.trim();
    match name {
        "quit" | "exit" | "q" => return Next::Quit,
        "compact" => return Next::Compact(arguments.to_string()),
        "init" => return send_as_user(ui, "/init", prompt::INIT_PROMPT),
        "model" if arguments.is_empty() => return Next::OpenModels(Purpose::Model),
        "scoped-models" => return Next::OpenModels(Purpose::ScopedModels),
        "providers" => return open_provider_models(app, ui),
        "login" => login::open_login_list(ui),
        "logout" => login::open_logout_list(ui),
        "model" => set_model(app, ui, arguments),
        "mode" => {
            ui.mode = permissions::next_mode(ui.mode);
            ui.flash(&format!("mode: {}", mode_name(ui.mode)));
        }
        "config" => ui.window = Some(Window::Settings(Panel::default())),
        "new" => new_session(app, ui, false),
        "clear" => new_session(app, ui, true),
        "resume" => open_session_list(app, ui),
        "fork" => fork(app, ui),
        "title" => set_title(app, ui, arguments),
        "export" => export(app, ui, arguments),
        "copy" => copy_answer(ui),
        "memory" => open_memory_list(app, ui),
        "search" => search(ui, arguments),
        "permissions" => permissions_command(app, ui, arguments),
        "undo" => return Next::Rewind(rewind::Job::Undo),
        "rewind" => return Next::Rewind(rewind::Job::List),
        "agents" => dashboard::open(ui, &app.peers, Board::Agents, 0),
        "sessions" => dashboard::open(ui, &app.peers, Board::Sessions, 0),
        _ => return report(app, ui, name, arguments),
    }
    Next::Wait
}

/// The commands that only open a window of lines, then custom commands.
fn report(app: &App, ui: &mut Ui, name: &str, arguments: &str) -> Next {
    let agent = &app.agent;
    let (title, lines) = match name {
        "help" => ("Commands", reports::help(&app.commands)),
        "shortcuts" => ("Keyboard shortcuts", reports::shortcuts()),
        "cost" => ("Cost", reports::cost(agent, ui.total_cost)),
        "context" => ("Context", reports::context(agent, ui.context_window)),
        "doctor" => ("Doctor", reports::doctor(&ui.config)),
        "skills" => ("Skills", reports::skills(&agent.system_prompt)),
        "mcp" => {
            let names: Vec<String> = agent
                .tools
                .iter()
                .map(|tool| tool.name().to_string())
                .collect();
            ("MCP servers", reports::mcp(&ui.config, &names))
        }
        _ => return custom_command(app, ui, name, arguments),
    };
    ui.window = Some(Window::Text {
        title: title.to_string(),
        lines,
        scroll: 0,
    });
    Next::Wait
}

fn custom_command(app: &App, ui: &mut Ui, name: &str, arguments: &str) -> Next {
    let Some(command) = app.commands.iter().find(|command| command.name == name) else {
        ui.transcript.push(Item::Notice(format!(
            "Unknown command /{name}; /help lists them."
        )));
        return Next::Wait;
    };
    send_as_user(
        ui,
        &format!("/{name} {arguments}"),
        &command.expand(arguments),
    )
}

/// Shows `shown` as the prompt and sends `text` to the model.
fn send_as_user(ui: &mut Ui, shown: &str, text: &str) -> Next {
    ui.transcript.push(Item::User(shown.trim().to_string()));
    Next::Send(Message::user(text))
}

/// `#note`: saved to this project's memory, whose index the next sessions see.
pub fn remember(app: &App, ui: &mut Ui, note: &str) {
    if note.is_empty() {
        return;
    }
    match memory::remember(&app.agent.context.project_dir, note) {
        Ok(path) => ui
            .transcript
            .push(Item::Notice(format!("Remembered in {}", path.display()))),
        Err(error) => ui
            .transcript
            .push(Item::Error(format!("could not remember: {error}"))),
    }
}

/// Moves the conversation to `model` and starts new sessions with it.
fn set_model(app: &mut App, ui: &mut Ui, model: &str) {
    app.agent.model = model.to_string();
    app.agent.context_window = None;
    ui.model = model.to_string();
    ui.context_window = None;
    ui.flash(&format!("model: {model}"));
    if let Err(error) = config::save_model(app.agent.client.provider().id, model) {
        ui.transcript.push(Item::Error(format!(
            "could not save the model for new sessions: {error}"
        )));
    }
}

/// Ctrl+P: the scoped model after the current one, on its own provider.
pub fn cycle_model(app: &mut App, ui: &mut Ui) {
    let scoped = ui.config.scoped_models.clone();
    if scoped.is_empty() {
        ui.flash("No scoped models; /scoped-models pins some");
        return;
    }
    let current = providers::scoped_entry(app.agent.client.provider().id, &app.agent.model);
    let next = scoped
        .iter()
        .position(|entry| *entry == current)
        .map_or(0, |index| (index + 1) % scoped.len());
    choose_model(app, ui, &scoped[next]);
}

/// Moves to the entry's provider when it is another one, then to its model.
fn choose_model(app: &mut App, ui: &mut Ui, entry: &str) {
    let (provider_id, model) = providers::scoped_model(entry);
    if provider_id != app.agent.client.provider().id {
        let Some(provider) = providers::find(provider_id) else {
            return;
        };
        if !login::use_provider(app, ui, provider) {
            return;
        }
    }
    set_model(app, ui, model);
}

/// Opens a model list. `/model` lists the scoped models when there are
/// some, whatever their provider. Otherwise it and `/scoped-models` list
/// the models of every provider with a login or a key. Background models are `OpenRouter` ids, so that
/// list is `OpenRouter`'s alone. Each row starts with its provider.
pub async fn open_model_list(app: &App, ui: &mut Ui, purpose: Purpose) {
    if purpose == Purpose::BackgroundModel && !app.agent.client.is_openrouter() {
        ui.flash("Background models are for OpenRouter; /model switches back");
        return;
    }
    let scoped = ui.config.scoped_models.clone();
    if purpose == Purpose::Model && !scoped.is_empty() {
        let items = scoped_items(&scoped);
        ui.window = Some(Window::Picker(Picker::single("Model", items), purpose));
        return;
    }
    let listed = if purpose == Purpose::BackgroundModel {
        vec![app.agent.client.provider()]
    } else {
        let Some(saved) = login::saved_logins(ui) else {
            return;
        };
        let mut usable = login::usable_providers(&saved);
        // Routers list hundreds of models; first, they would bury the others.
        usable.sort_by_key(|provider| is_router(provider.id));
        usable
    };
    ui.flash("Loading the model list…");
    // The flash is only seen if this draw happens before the fetch.
    let _ = ui.draw();
    let items = list_models(app, ui, &listed).await;
    if items.is_empty() {
        return;
    }
    let picker = match purpose {
        Purpose::ScopedModels => Picker::multi("Scoped models", items, &scoped),
        Purpose::BackgroundModel => Picker::single("Model for titles and summaries", items),
        _ => Picker::single("Model", items),
    };
    ui.window = Some(Window::Picker(picker, purpose));
}

/// The models of each provider; a provider whose list fails is reported
/// and left out.
async fn list_models(app: &App, ui: &mut Ui, listed: &[&'static Provider]) -> Vec<PickerItem> {
    let width = listed
        .iter()
        .map(|provider| provider.id.len())
        .max()
        .unwrap_or(0);
    let mut items = Vec::new();
    for provider in listed {
        let client = if provider.id == app.agent.client.provider().id {
            app.agent.client.clone()
        } else {
            match Client::for_provider(provider.id, &ui.config) {
                Ok(client) => client,
                Err(error) => {
                    let message = format!("could not reach {}: {error}", provider.name);
                    ui.transcript.push(Item::Error(message));
                    continue;
                }
            }
        };
        match models::all(&client).await {
            Ok(all) => items.extend(
                all.iter()
                    .map(|model| model_item(provider.id, width, model)),
            ),
            Err(error) => {
                let message = format!("could not list {}'s models: {error}", provider.name);
                ui.transcript.push(Item::Error(message));
            }
        }
    }
    items
}

/// The scoped models as rows, each with its provider.
fn scoped_items(scoped: &[String]) -> Vec<PickerItem> {
    let width = scoped
        .iter()
        .map(|entry| providers::scoped_model(entry).0.len())
        .max()
        .unwrap_or(0);
    let mut items = Vec::new();
    for entry in scoped {
        let (provider_id, model) = providers::scoped_model(entry);
        items.push(PickerItem {
            key: entry.clone(),
            label: format!("{provider_id:<width$}  {model}"),
            detail: String::new(),
        });
    }
    items
}

/// A model with its provider, context window, prices per million tokens,
/// and a warning when it cannot call tools. Prices come from `OpenRouter`
/// and `AnonRouter` alone; other providers give a context window at most.
fn model_item(provider_id: &str, width: usize, model: &ModelInfo) -> PickerItem {
    let mut details = Vec::new();
    if model.context_length > 0 {
        details.push(format!("{}k", model.context_length / 1000));
    }
    if is_router(provider_id) {
        details.push(format!(
            "${:.2}/${:.2} per M",
            model.prompt_price, model.completion_price
        ));
    }
    if !model.supports_tools {
        details.push("no tools".to_string());
    }
    PickerItem {
        key: providers::scoped_entry(provider_id, &model.id),
        label: format!("{provider_id:<width$}  {}", model.id),
        detail: details.join(" · "),
    }
}

/// `/providers`: the models of `/model` whose service routes between
/// providers (`OpenRouter`, `AnonRouter`), the current one first. With one
/// such model its providers open at once.
fn open_provider_models(app: &App, ui: &mut Ui) -> Next {
    let current = providers::scoped_entry(app.agent.client.provider().id, &app.agent.model);
    let mut entries = vec![current];
    entries.extend(ui.config.scoped_models.iter().cloned());
    let mut seen = std::collections::BTreeSet::new();
    entries.retain(|entry| routes(entry) && seen.insert(entry.clone()));
    match entries.as_slice() {
        [] => {
            ui.flash("Only OpenRouter and AnonRouter models have providers to choose");
            Next::Wait
        }
        [only] => Next::OpenProviders(only.clone()),
        _ => {
            let picker = Picker::single(
                "Choose the providers of which model?",
                scoped_items(&entries),
            );
            ui.window = Some(Window::Picker(picker, Purpose::ProviderModels));
            Next::Wait
        }
    }
}

fn routes(entry: &str) -> bool {
    let (provider_id, _) = providers::scoped_model(entry);
    is_router(provider_id)
}

/// Whether the service offers other companies' models and routes between
/// their providers.
fn is_router(provider_id: &str) -> bool {
    provider_id == providers::OPENROUTER || provider_id == providers::ANONROUTER
}

/// A scoped-model entry's providers, cheapest first, marked as the config
/// has them. Marked ones are tried from the top.
pub async fn open_provider_choice(app: &mut App, ui: &mut Ui, entry: &str) {
    ui.flash("Loading the providers…");
    // The flash is only seen if this draw happens before the fetch.
    let _ = ui.draw();
    let (provider_id, model) = providers::scoped_model(entry);
    let found = match client_for(app, ui, provider_id) {
        Ok(client) => models::providers_of(&client, model).await,
        Err(error) => Err(error),
    };
    let found = match found {
        Ok(found) => found,
        Err(error) => {
            ui.transcript.push(Item::Error(format!(
                "could not list the providers of {entry}: {error}"
            )));
            return;
        }
    };
    let width = found
        .iter()
        .map(|provider| provider.tag.len())
        .max()
        .unwrap_or(0);
    let items = found
        .iter()
        .map(|provider| provider_item(provider, width))
        .collect();
    let chosen = ui
        .config
        .models
        .get(entry)
        .map(|options| options.providers.clone())
        .unwrap_or_default();
    let title = format!("Providers for {entry}, tried from the top");
    app.providers_entry = entry.to_string();
    ui.window = Some(Window::Picker(
        Picker::multi(&title, items, &chosen),
        Purpose::ModelProviders,
    ));
}

/// The session's client when it is `provider_id`'s, else a new one.
fn client_for(app: &App, ui: &Ui, provider_id: &str) -> prodip_core::Result<Client> {
    if provider_id == app.agent.client.provider().id {
        return Ok(app.agent.client.clone());
    }
    Client::for_provider(provider_id, &ui.config)
}

/// `deepinfra/fp4  DeepInfra` with its prices per million tokens, its
/// context window and a warning when it cannot call tools.
fn provider_item(provider: &ModelProvider, width: usize) -> PickerItem {
    let mut details = vec![format!(
        "${:.3}/${:.3} per M",
        provider.prompt_price, provider.completion_price
    )];
    if provider.context_length > 0 {
        details.push(format!("{}k", provider.context_length / 1000));
    }
    if !provider.supports_tools {
        details.push("no tools".to_string());
    }
    PickerItem {
        key: provider.tag.clone(),
        label: format!("{:<width$}  {}", provider.tag, provider.name),
        detail: details.join(" · "),
    }
}

/// Ctrl+S in `/scoped-models` or `/providers`: saves the marks; the list
/// stays open.
pub fn save_marks(app: &mut App, ui: &mut Ui) {
    let Some(Window::Picker(picker, purpose)) = &ui.window else {
        return;
    };
    let (chosen, purpose) = (picker.chosen(), *purpose);
    let saved = match purpose {
        Purpose::ScopedModels => save_scoped_models(ui, chosen),
        Purpose::ModelProviders => save_model_providers(app, ui, chosen),
        _ => return,
    };
    if !saved {
        return;
    }
    if let Some(Window::Picker(picker, _)) = &mut ui.window {
        picker.mark_saved();
    }
}

/// Enter in a single-choice list: acts on the choice and closes the list.
pub fn picked(app: &mut App, ui: &mut Ui) -> Next {
    let Some(Window::Picker(picker, purpose)) = ui.window.take() else {
        return Next::Wait;
    };
    let Some(key) = picker.current().map(|item| item.key.clone()) else {
        return Next::Wait;
    };
    match purpose {
        Purpose::Model => choose_model(app, ui, &key),
        Purpose::BackgroundModel => save_background_model(app, ui, &key),
        Purpose::Resume => open_session(app, ui, Path::new(&key)),
        Purpose::Memory => open_in_editor(ui, Path::new(&key)),
        Purpose::Login => return login::picked_login(ui, &key),
        Purpose::Logout => login::picked_logout(app, ui, &key),
        Purpose::Rewind => return Next::Rewind(rewind::Job::Restore(key)),
        Purpose::ProviderModels => return Next::OpenProviders(key),
        Purpose::ScopedModels | Purpose::ModelProviders => {}
    }
    Next::Wait
}

/// Saves the scoped models to the user's config; false when that failed,
/// which is reported.
fn save_scoped_models(ui: &mut Ui, chosen: Vec<String>) -> bool {
    let values = chosen.iter().cloned().map(Value::String).collect();
    if let Err(error) = config::set_user_value("scoped_models", Value::Array(values)) {
        ui.transcript.push(Item::Error(format!(
            "could not save the scoped models: {error}"
        )));
        return false;
    }
    ui.config.scoped_models = chosen;
    true
}

/// Saves the providers as the model's `providers` and uses them from the
/// next request; false when saving failed, which is reported.
fn save_model_providers(app: &mut App, ui: &mut Ui, chosen: Vec<String>) -> bool {
    let entry = app.providers_entry.clone();
    let values = chosen.iter().cloned().map(Value::String).collect();
    let keys = ["models", entry.as_str(), "providers"];
    if let Err(error) = config::set_user_value_at(&keys, Value::Array(values)) {
        ui.transcript.push(Item::Error(format!(
            "could not save the providers: {error}"
        )));
        return false;
    }
    ui.config.models.entry(entry).or_default().providers = chosen;
    app.agent.config = Arc::new(ui.config.clone());
    true
}

fn save_background_model(app: &mut App, ui: &mut Ui, model: &str) {
    if let Err(error) = config::set_user_value("background_model", Value::String(model.to_string()))
    {
        ui.transcript
            .push(Item::Error(format!("could not save the model: {error}")));
        return;
    }
    ui.config.background_model = model.to_string();
    app.agent.config = Arc::new(ui.config.clone());
    ui.window = Some(Window::Settings(Panel::default()));
}

fn new_session(app: &mut App, ui: &mut Ui, clear_window: bool) {
    let created = setup::sessions_dir()
        .and_then(|dir| Session::create(&dir, &app.agent.context.project_dir, &app.agent.model));
    match created {
        Ok(session) => {
            app.agent.context.session_dir = session.files_dir();
            app.agent.session = Some(session);
            app.agent.messages.clear();
            app.agent.last_prompt_tokens = 0;
            ui.title = None;
            ui.prompt_tokens = app.agent.estimated_prompt_tokens();
            ui.tokens_estimated = true;
            if clear_window {
                ui.transcript.clear();
            }
            ui.transcript.push(Item::Notice("New session.".to_string()));
        }
        Err(error) => ui
            .transcript
            .push(Item::Error(format!("could not start a session: {error}"))),
    }
}

/// This folder's sessions, newest first, to search and open.
fn open_session_list(app: &App, ui: &mut Ui) {
    let project = &app.agent.context.project_dir;
    let summaries = match setup::sessions_dir().and_then(|dir| session::list(&dir)) {
        Ok(summaries) => summaries,
        Err(error) => {
            ui.transcript
                .push(Item::Error(format!("could not list sessions: {error}")));
            return;
        }
    };
    let current = app
        .agent
        .session
        .as_ref()
        .map(|session| session.path().to_path_buf());
    let items: Vec<PickerItem> = summaries
        .into_iter()
        .filter(|summary| summary.message_count > 0)
        .filter(|summary| summary.project == *project && Some(&summary.path) != current.as_ref())
        .map(|summary| PickerItem {
            key: summary.path.display().to_string(),
            detail: format!(
                "{} · {} messages",
                age(summary.modified),
                summary.message_count
            ),
            label: summary.title,
        })
        .collect();
    if items.is_empty() {
        ui.flash("No earlier sessions in this folder");
        return;
    }
    ui.window = Some(Window::Picker(
        Picker::single("Resume a session", items),
        Purpose::Resume,
    ));
}

fn open_session(app: &mut App, ui: &mut Ui, path: &Path) {
    match Session::open(path) {
        Ok((session, entries)) => use_session(app, ui, session, &entries),
        Err(error) => ui
            .transcript
            .push(Item::Error(format!("could not open the session: {error}"))),
    }
}

/// Makes the session current and shows its conversation.
fn use_session(app: &mut App, ui: &mut Ui, session: Session, entries: &[session::Entry]) {
    app.agent.messages = session::messages_on_branch(entries);
    app.agent.context.session_dir = session.files_dir();
    app.agent.session = Some(session);
    app.agent.last_prompt_tokens = 0;
    ui.transcript.clear();
    show_history(ui, &app.agent.messages);
    ui.prompt_tokens = app.agent.estimated_prompt_tokens();
    ui.tokens_estimated = true;
    ui.transcript.push(Item::Notice(format!(
        "Resumed: {} messages.",
        app.agent.messages.len()
    )));
}

fn fork(app: &mut App, ui: &mut Ui) {
    let Some(path) = app
        .agent
        .session
        .as_ref()
        .map(|session| session.path().to_path_buf())
    else {
        ui.flash("There is no session to fork");
        return;
    };
    match session::fork(&path) {
        Ok((session, entries)) => {
            use_session(app, ui, session, &entries);
            ui.transcript.push(Item::Notice(
                "Forked: this is a copy; the original stays as it was.".to_string(),
            ));
        }
        Err(error) => ui
            .transcript
            .push(Item::Error(format!("could not fork: {error}"))),
    }
}

fn set_title(app: &mut App, ui: &mut Ui, title: &str) {
    if title.is_empty() {
        ui.flash("Usage: /title <text>");
        return;
    }
    let saved = app
        .agent
        .session
        .as_mut()
        .map_or(Ok(()), |session| session.set_title(title));
    match saved {
        Ok(()) => ui.title = Some(title.to_string()),
        Err(error) => ui
            .transcript
            .push(Item::Error(format!("could not save the title: {error}"))),
    }
}

/// Saves the session as Markdown, by default in the project folder.
fn export(app: &App, ui: &mut Ui, file: &str) {
    let Some(session_path) = app
        .agent
        .session
        .as_ref()
        .map(|session| session.path().to_path_buf())
    else {
        ui.flash("There is no session to export");
        return;
    };
    let target = if file.is_empty() {
        PathBuf::from("prodip-session.md")
    } else {
        PathBuf::from(file)
    };
    let target = app.agent.context.project_dir.join(target);
    let written = Session::open(&session_path)
        .map(|(_, entries)| session::to_markdown(&entries))
        .and_then(|markdown| std::fs::write(&target, markdown).map_err(Into::into));
    match written {
        Ok(()) => ui
            .transcript
            .push(Item::Notice(format!("Exported to {}", target.display()))),
        Err(error) => ui
            .transcript
            .push(Item::Error(format!("could not export: {error}"))),
    }
}

fn copy_answer(ui: &mut Ui) {
    let Some(answer) = ui.transcript.last_answer().map(str::to_string) else {
        ui.flash("There is no answer to copy yet");
        return;
    };
    match clipboard::copy(&answer) {
        Ok(()) => ui.flash("Copied the last answer"),
        Err(reason) => ui.flash(&reason),
    }
}

fn search(ui: &mut Ui, query: &str) {
    if query.is_empty() {
        ui.flash("Usage: /search <text>");
        return;
    }
    let lines = match setup::sessions_dir().and_then(|dir| session::search(&dir, query)) {
        Ok(hits) if hits.is_empty() => vec![Line::plain("No matches.")],
        Ok(hits) => hits
            .iter()
            .take(50)
            .map(|hit| Line::plain(&format!("{}: {}", hit.path.display(), hit.text)))
            .collect(),
        Err(error) => vec![Line::plain(&format!("Search failed: {error}"))],
    };
    ui.window = Some(Window::Text {
        title: format!("Sessions with “{query}”"),
        lines,
        scroll: 0,
    });
}

/// `/permissions` lists the rules; `/permissions remove <rule>` takes one
/// out of this project's local settings.
fn permissions_command(app: &mut App, ui: &mut Ui, arguments: &str) {
    if let Some(rule) = arguments.strip_prefix("remove ") {
        let removed = config::remove_local_allow_rule(&app.agent.context.project_dir, rule.trim());
        match removed {
            Ok(true) => ui.flash(&format!(
                "Removed {}; it applies from the next session",
                rule.trim()
            )),
            Ok(false) => ui.flash("No such rule in .prodip/config.local.toml"),
            Err(error) => ui
                .transcript
                .push(Item::Error(format!("could not remove the rule: {error}"))),
        }
        return;
    }
    let lines = reports::permissions(&ui.config, app.agent.grants.rules());
    ui.window = Some(Window::Text {
        title: "Permissions".to_string(),
        lines,
        scroll: 0,
    });
}

/// The instruction and memory files, to open one in an editor.
fn open_memory_list(app: &App, ui: &mut Ui) {
    let project = &app.agent.context.project_dir;
    let mut items = Vec::new();
    if let Ok(path) = memory::user_instructions_path() {
        items.push(memory_item(&path, "your instructions, for every project"));
    }
    items.push(memory_item(
        &project.join("AGENTS.md"),
        "the project's shared instructions",
    ));
    items.push(memory_item(
        &project.join(memory::LOCAL_INSTRUCTIONS),
        "your instructions for this project, not committed",
    ));
    for path in memory::files(project).unwrap_or_default() {
        items.push(memory_item(
            &path,
            "what Prodip remembered for this project",
        ));
    }
    ui.window = Some(Window::Picker(
        Picker::single("Edit instructions or memory", items),
        Purpose::Memory,
    ));
}

fn memory_item(path: &Path, detail: &str) -> PickerItem {
    PickerItem {
        key: path.display().to_string(),
        label: path.display().to_string(),
        detail: detail.to_string(),
    }
}

/// Opens the file in the user's editor in a new terminal window, so this
/// window keeps running.
fn open_in_editor(ui: &mut Ui, path: &Path) {
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".to_string());
    let terminal = if std::env::var_os("KITTY_WINDOW_ID").is_some() {
        "kitty".to_string()
    } else {
        std::env::var("TERMINAL").unwrap_or_else(|_| "xterm".to_string())
    };
    let started = Process::new(&terminal)
        .arg("-e")
        .arg(&editor)
        .arg(path)
        .spawn();
    match started {
        Ok(mut child) => {
            // Reaped on its own thread so the editor's window can stay open.
            std::thread::spawn(move || child.wait());
            ui.flash(&format!(
                "Opened {} in {editor}; the next session reads it",
                path.display()
            ));
        }
        Err(error) => ui
            .transcript
            .push(Item::Error(format!("could not start {terminal}: {error}"))),
    }
}

/// `5m ago`, `3h ago`, `2d ago`.
pub fn age(modified: SystemTime) -> String {
    let seconds = SystemTime::now()
        .duration_since(modified)
        .map_or(0, |elapsed| elapsed.as_secs());
    match seconds {
        0..60 => "just now".to_string(),
        60..3600 => format!("{}m ago", seconds / 60),
        3600..86_400 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn ages_read_like_a_person_would_say_them() {
        let now = SystemTime::now();
        assert_eq!(age(now), "just now");
        assert_eq!(age(now - Duration::from_hours(2)), "2h ago");
    }
}
