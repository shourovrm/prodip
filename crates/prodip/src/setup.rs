//! Putting an agent together at start: config, plugins, skills, hooks, MCP
//! servers, tools, the session and the system prompt.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use prodip_core::agent::{Agent, Compaction, Events, Inbox};
use prodip_core::checkpoints::Checkpoints;
use prodip_core::client::Client;
use prodip_core::config::{self, Config};
use prodip_core::delegate::Delegate;
use prodip_core::peers::SharedSnapshot;
use prodip_core::permissions::SessionGrants;
use prodip_core::plugins::commands::{self, Command};
use prodip_core::plugins::hooks::Hooks;
use prodip_core::plugins::{self, Plugin, mcp, skills};
use prodip_core::providers::OPENROUTER;
use prodip_core::session::{self, Session};
use prodip_core::tool::{Tool, ToolContext};
use prodip_core::tools::SendMessage;
use prodip_core::tools::web_search::WebSearch;
use prodip_core::{Result, media, memory, paths, prompt, tools};

pub struct Setup {
    pub agent: Agent,
    /// What other sessions read about this one; `send_message` signs with it.
    pub snapshot: SharedSnapshot,
    pub commands: Vec<Command>,
    /// Problems worth showing that did not stop the start, such as an MCP
    /// server that failed to connect.
    pub notices: Vec<String>,
}

/// Where the session comes from.
pub enum SessionChoice {
    New,
    /// The newest session of this project, or a new one when there is none.
    ContinueLatest,
}

/// Builds the agent for a project folder.
///
/// # Errors
/// Fails on a broken config, a missing API key, or a session that cannot be written.
pub async fn start(
    project_dir: &Path,
    trusted: bool,
    events: &Events,
    choice: SessionChoice,
) -> Result<Setup> {
    let config = Arc::new(Config::load(project_dir, trusted)?);
    let client = Client::new(&config)?;
    let plugins = plugins::discover(&plugins::user_plugins_dir()?, project_dir, trusted)?;
    let hooks = Arc::new(Hooks::load(&config.hooks, &plugins)?);
    let snapshot = SharedSnapshot::default();
    let (tools, mut notices) = collect_tools(&config, &client, &plugins, &snapshot).await?;
    let (session, messages) = open_session(project_dir, &config.model, &choice)?;
    let checkpoints = open_checkpoints(project_dir, &config, &mut notices);
    let mut agent = Agent {
        client,
        model: config.model.clone(),
        mode: config.permissions.mode,
        context: tool_context(project_dir, &session, &config, events),
        system_prompt: system_prompt(project_dir, trusted, &plugins, &config)?,
        tools,
        hooks,
        grants: SessionGrants::new(),
        messages,
        session: Some(session),
        context_window: None,
        last_prompt_tokens: 0,
        compaction: Compaction::Ready,
        usage_by_model: BTreeMap::new(),
        routed_providers: BTreeMap::new(),
        checkpoints,
        turn_checkpoint: None,
        inbox: Inbox::default(),
        config,
    };
    add_delegate(&mut agent, events);
    let commands = commands::discover(&commands::command_dirs(project_dir, trusted, &plugins)?)?;
    Ok(Setup {
        agent,
        snapshot,
        commands,
        notices,
    })
}

/// The tool that hands tasks to subagents, which get the agent's other tools.
fn add_delegate(agent: &mut Agent, events: &Events) {
    let delegate = Delegate {
        client: agent.client.clone(),
        config: Arc::clone(&agent.config),
        tools: agent.tools.clone(),
        hooks: Arc::clone(&agent.hooks),
        events: events.clone(),
    };
    agent.tools.push(Arc::new(delegate));
}

/// The project's checkpoint store when checkpoints or auto-commit are on;
/// when it cannot be opened, the session runs without and says why. So it
/// does in the home folder or above, where a checkpoint would copy every
/// file the user has.
fn open_checkpoints(
    project_dir: &Path,
    config: &Config,
    notices: &mut Vec<String>,
) -> Option<Checkpoints> {
    if !config.git.checkpoints && !config.git.auto_commit {
        return None;
    }
    if std::env::home_dir().is_some_and(|home| home.starts_with(project_dir)) {
        notices.push(
            "No /undo or auto-commit here: they would copy your whole home folder. \
             Start Prodip in a project folder to have them."
                .to_string(),
        );
        return None;
    }
    match Checkpoints::open(project_dir) {
        Ok(checkpoints) => Some(checkpoints),
        Err(error) => {
            notices.push(format!("No checkpoints this session: {error}"));
            None
        }
    }
}

/// What every tool call gets: the folders, the sandbox, and the channel
/// `ask_user` sends its questions through.
fn tool_context(
    project_dir: &Path,
    session: &Session,
    config: &Config,
    events: &Events,
) -> ToolContext {
    ToolContext {
        project_dir: project_dir.to_path_buf(),
        session_dir: session.files_dir(),
        sandbox: config.sandbox.clone(),
        events: Some(events.clone()),
    }
}

/// The system prompt with the user's and the project's instructions, the
/// memory index, and the skills: all of them except the unchosen ones in
/// `~/.claude/skills`.
fn system_prompt(
    project_dir: &Path,
    trusted: bool,
    plugins: &[Plugin],
    config: &Config,
) -> Result<String> {
    let found = skills::discover(&skills::skill_dirs(project_dir, trusted, plugins)?)?;
    let claude_dir = std::env::home_dir()
        .unwrap_or_default()
        .join(".claude/skills");
    let chosen = skills::keep_chosen_claude_skills(found, &claude_dir, &config.claude_skills);
    let user_instructions = memory::user_instructions()?;
    let project_instructions = prompt::project_instructions(project_dir);
    let memory = memory::prompt_section(project_dir)?;
    Ok(prompt::system_prompt(&prompt::PromptParts {
        project_dir,
        user_instructions: user_instructions.as_deref(),
        project_instructions: project_instructions.as_deref(),
        skills: &chosen,
        memory: Some(memory.as_str()).filter(|section| !section.is_empty()),
    }))
}

/// Built-in tools, media tools whose model is set, a web search tool when a
/// search key is set, and MCP tools. Media models are `OpenRouter`'s, so
/// those tools need an `OpenRouter` key whichever provider the conversation
/// uses.
async fn collect_tools(
    config: &Config,
    client: &Client,
    plugins: &[Plugin],
    snapshot: &SharedSnapshot,
) -> Result<(Vec<Arc<dyn Tool>>, Vec<String>)> {
    let mut tools = tools::built_in(
        config.limits.tool_output_chars,
        config.limits.bash_timeout_secs,
    );
    tools.push(Arc::new(SendMessage {
        snapshot: Arc::clone(snapshot),
        runtime_dir: paths::runtime_dir()?,
    }));
    let mut notices = Vec::new();
    let openrouter = if client.is_openrouter() {
        Ok(client.clone())
    } else {
        Client::for_provider(OPENROUTER, config)
    };
    match openrouter {
        Ok(openrouter) => tools.extend(media::tools(&config.media, &openrouter)),
        Err(error) if has_media_model(config) => {
            notices.push(format!("No image or video tools: {error}"));
        }
        Err(_) => {}
    }
    if let Some(search) = WebSearch::from_config(&config.search, config.limits.tool_output_chars) {
        tools.push(Arc::new(search));
    }
    let mut servers = config.mcp.clone();
    servers.extend(mcp::plugin_servers(plugins)?);
    let (mcp_tools, failures) = mcp::connect(&servers).await;
    tools.extend(mcp_tools);
    for failure in failures {
        notices.push(format!("MCP: {failure}"));
    }
    Ok((tools, notices))
}

fn has_media_model(config: &Config) -> bool {
    let media = &config.media;
    media.image_model.is_some() || media.vector_model.is_some() || media.video_model.is_some()
}

fn open_session(
    project_dir: &Path,
    model: &str,
    choice: &SessionChoice,
) -> Result<(Session, Vec<prodip_core::message::Message>)> {
    let sessions_dir = sessions_dir()?;
    if let SessionChoice::ContinueLatest = choice
        && let Some(path) = session::latest_for_project(&sessions_dir, project_dir)?
    {
        let (session, entries) = Session::open(&path)?;
        return Ok((session, session::messages_on_branch(&entries)));
    }
    Ok((
        Session::create(&sessions_dir, project_dir, model)?,
        Vec::new(),
    ))
}

/// `~/.local/share/prodip/sessions`.
///
/// # Errors
/// Fails when the data folder cannot be found.
pub fn sessions_dir() -> Result<PathBuf> {
    Ok(paths::data_dir()?.join("sessions"))
}

/// Whether the project has settings that only load once trusted.
pub fn has_project_settings(project_dir: &Path) -> bool {
    project_dir.join(".prodip").exists() || project_dir.join(".claude").exists()
}

/// Asks on the plain terminal, before the interface starts, whether to trust
/// the project's `.prodip/` and `.claude/` folders.
///
/// # Errors
/// Fails when stdin cannot be read or the answer cannot be saved.
pub fn ask_trust(project_dir: &Path) -> Result<bool> {
    println!(
        "{} has its own Prodip or Claude settings (config, skills, hooks, plugins).\nHooks run commands. Trust this folder? [y/N] ",
        project_dir.display()
    );
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if !answer.trim().eq_ignore_ascii_case("y") {
        return Ok(false);
    }
    config::trust(project_dir)?;
    Ok(true)
}
