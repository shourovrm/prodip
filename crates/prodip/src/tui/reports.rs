//! The read-only windows slash commands open: help, shortcuts, cost,
//! context, permissions, doctor, skills and MCP servers. Each is a list of
//! lines; the window scrolls them.

use prodip_core::agent::Agent;
use prodip_core::config::Config;
use prodip_core::permissions::READ_ONLY_COMMANDS;
use prodip_core::plugins::commands::Command;
use prodip_core::{doctor, prompt};

use super::text::{ACCENT, ADDED, DIM, ERROR, Line, Style};

/// Built-in commands with what they do; autocomplete and `/help` use it.
pub const BUILT_IN: &[(&str, &str)] = &[
    ("help", "this list"),
    ("shortcuts", "the keyboard shortcuts"),
    ("model", "choose from your scoped models, or /model <id>"),
    ("scoped-models", "pin the models /model and Ctrl+P offer"),
    ("login", "sign in to a provider: browser or API key"),
    ("logout", "forget a saved login"),
    (
        "providers",
        "choose which providers serve this model (OpenRouter, AnonRouter)",
    ),
    (
        "undo",
        "put the files back as they were before the last change",
    ),
    ("rewind", "put the files back to a chosen checkpoint"),
    ("agents", "this session's subagents and their work (Ctrl+A)"),
    (
        "sessions",
        "the other Prodip sessions: watch, answer, message, stop",
    ),
    ("mode", "cycle the permission mode (also Shift+Tab)"),
    ("config", "settings: models, auto-compact, footer, sandbox"),
    (
        "compact",
        "replace the conversation with a summary; /compact <what to keep>",
    ),
    ("context", "what fills the context window"),
    ("cost", "what this session cost, by model"),
    ("copy", "copy the last answer"),
    ("resume", "open an earlier session of this folder"),
    ("new", "start a new session"),
    ("clear", "start a new session and clear the window"),
    ("fork", "continue in a copy of this session"),
    ("title", "rename this session; /title <text>"),
    ("export", "save this session as Markdown; /export <file>"),
    ("search", "find text in all sessions; /search <text>"),
    ("memory", "edit instructions and memory in another window"),
    ("init", "ask the model to write AGENTS.md for this project"),
    (
        "permissions",
        "rules and the commands allowed without asking",
    ),
    ("skills", "the skills the model can load"),
    ("mcp", "MCP servers and their tools"),
    ("doctor", "check the setup: keys, tools, sandbox"),
    ("quit", "leave (also /q, /exit, Ctrl+D)"),
];

const SHORTCUTS: &[(&str, &str)] = &[
    (
        "Enter",
        "send; during a run, queue the message for after it",
    ),
    ("Ctrl+Enter", "send now, stopping the run"),
    ("Shift+Enter, Ctrl+J", "new line"),
    ("Esc", "stop the run; close a window; clear suggestions"),
    ("Tab", "take the highlighted suggestion"),
    ("/", "commands, suggested as you type"),
    (
        "@",
        "files and folders of the project, suggested as you type",
    ),
    ("#", "at the start: remember this note for the project"),
    ("!", "at the start: run this command in your own shell"),
    ("Shift+Tab", "cycle the permission mode"),
    ("Ctrl+P", "next scoped model"),
    ("Ctrl+T", "show or hide the model's thinking"),
    ("Ctrl+V", "paste a picture or text"),
    ("Page Up, Page Down, wheel", "scroll the conversation"),
    ("Ctrl+Home, Ctrl+End", "top and bottom of the conversation"),
    ("Mouse drag", "select text; letting go copies it"),
    ("Up, Down", "the line above or below, then earlier messages"),
    ("Home, End, Ctrl+E", "start and end of the line"),
    ("Ctrl+Left, Alt+B", "back one word"),
    ("Ctrl+Right, Alt+F", "forward one word"),
    ("Ctrl+W, Alt+Backspace", "delete the word before the cursor"),
    ("Alt+D", "delete the word after the cursor"),
    ("Ctrl+U, Ctrl+K", "delete to the start or end of the line"),
    ("Ctrl+Y", "put back the text these keys deleted last"),
    ("Ctrl+L", "draw the window again"),
    ("Ctrl+O", "show or hide the whole output of every tool call"),
    ("Ctrl+S", "save the marks in /scoped-models"),
    ("Ctrl+A", "the subagents dashboard"),
    ("Ctrl+G", "answer the session that waits for you"),
    ("Ctrl+C", "clear the input; on an empty input, leave"),
    ("Ctrl+D", "leave, on an empty input"),
];

fn two_columns(rows: &[(&str, &str)], width: usize) -> Vec<Line> {
    rows.iter()
        .map(|(name, about)| {
            let mut line = Line::styled(&format!("  {name:<width$}"), Style::color(ACCENT));
            line.push(&format!(" {about}"), Style::default());
            line
        })
        .collect()
}

pub fn help(commands: &[Command]) -> Vec<Line> {
    let mut lines = two_columns(BUILT_IN, 16);
    if !commands.is_empty() {
        lines.push(Line::default());
        lines.push(Line::styled(
            "Your and your plugins' commands",
            Style::color(DIM),
        ));
    }
    for command in commands {
        let mut line = Line::styled(&format!("  {:<16}", command.name), Style::color(ACCENT));
        line.push(&format!(" {}", command.description), Style::default());
        lines.push(line);
    }
    lines.push(Line::default());
    lines.push(Line::styled(
        "Keys: /shortcuts lists them.",
        Style::color(DIM),
    ));
    lines
}

pub fn shortcuts() -> Vec<Line> {
    two_columns(SHORTCUTS, 26)
}

pub fn cost(agent: &Agent, session_cost: f64) -> Vec<Line> {
    let mut lines = vec![Line::plain(&format!("This session: ${session_cost:.4}"))];
    for (model, usage) in &agent.usage_by_model {
        lines.push(Line::styled(
            &format!(
                "  {model}: ${:.4} · {} prompt, {} cached, {} answer tokens",
                usage.cost, usage.prompt_tokens, usage.cached_tokens, usage.completion_tokens
            ),
            Style::color(DIM),
        ));
    }
    lines
}

/// The system prompt's parts and the conversation, in estimated tokens.
pub fn context(agent: &Agent, window: Option<u64>) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut total = 0;
    for (name, tokens) in agent.context_breakdown() {
        total += tokens;
        lines.push(Line::plain(&format!("  {name:<24} ~{tokens} tokens")));
    }
    let share = match window.filter(|window| *window > 0) {
        Some(window) => format!(" of {window} ({}%)", total * 100 / window),
        None => String::new(),
    };
    lines.insert(
        0,
        Line::styled(&format!("~{total} tokens{share}"), Style::color(ACCENT)),
    );
    lines
}

pub fn permissions(config: &Config, session_rules: &[String]) -> Vec<Line> {
    let mut lines = Vec::new();
    let groups = [
        ("Deny", &config.permissions.deny),
        ("Ask", &config.permissions.ask),
        ("Allow", &config.permissions.allow),
    ];
    for (name, rules) in groups {
        lines.push(Line::styled(name, Style::color(ACCENT)));
        if rules.is_empty() {
            lines.push(Line::styled("  none", Style::color(DIM)));
        }
        lines.extend(rules.iter().map(|rule| Line::plain(&format!("  {rule}"))));
    }
    lines.push(Line::styled(
        "Allowed for this session",
        Style::color(ACCENT),
    ));
    lines.extend(
        session_rules
            .iter()
            .map(|rule| Line::plain(&format!("  {rule}"))),
    );
    lines.push(Line::styled(
        "Read-only commands allowed without asking",
        Style::color(ACCENT),
    ));
    lines.push(Line::plain(&format!("  {}", READ_ONLY_COMMANDS.join(", "))));
    lines.push(Line::default());
    lines.push(Line::styled(
        "/permissions remove <rule> takes a rule out of .prodip/config.local.toml",
        Style::color(DIM),
    ));
    lines
}

pub fn doctor(config: &Config) -> Vec<Line> {
    doctor::checks(config)
        .into_iter()
        .map(|check| {
            let (mark, color) = if check.ok {
                ("✓", ADDED)
            } else {
                ("✗", ERROR)
            };
            let mut line = Line::styled(&format!("  {mark} "), Style::color(color));
            line.push(&format!("{:<22}", check.name), Style::default());
            line.push(&format!(" {}", check.detail), Style::color(DIM));
            line
        })
        .collect()
}

/// The skills section of the system prompt, which is what the model sees.
pub fn skills(system_prompt: &str) -> Vec<Line> {
    let section = prompt::sections(system_prompt)
        .into_iter()
        .find(|(name, _)| *name == "Skills");
    match section {
        Some((_, text)) => text.lines().skip(1).map(Line::plain).collect(),
        None => vec![Line::styled("No skills are loaded.", Style::color(DIM))],
    }
}

/// Each configured server with the tools it gave, named `mcp__server__tool`.
pub fn mcp(config: &Config, tool_names: &[String]) -> Vec<Line> {
    if config.mcp.is_empty() {
        return vec![Line::styled(
            "No MCP servers are configured; see docs/architecture.md.",
            Style::color(DIM),
        )];
    }
    let mut lines = Vec::new();
    for server in config.mcp.keys() {
        let prefix = format!("mcp__{server}__");
        let tools: Vec<&str> = tool_names
            .iter()
            .filter_map(|name| name.strip_prefix(&prefix))
            .collect();
        let state = if tools.is_empty() {
            "no tools (not started?)".to_string()
        } else {
            format!("{} tools", tools.len())
        };
        lines.push(Line::styled(
            &format!("{server} · {state}"),
            Style::color(ACCENT),
        ));
        if !tools.is_empty() {
            lines.push(Line::plain(&format!("  {}", tools.join(", "))));
        }
    }
    lines
}
