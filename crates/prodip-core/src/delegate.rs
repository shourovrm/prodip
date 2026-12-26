//! `delegate`: hands a self-contained task to a subagent, a second agent with
//! its own short conversation, and returns its final answer. Every event of
//! the subagent reaches the screen wrapped in `Event::Subagent`, so the
//! screen can show a live transcript and still answer its permission
//! requests and questions. A subagent that may edit files works in its own
//! git worktree when the project is a repository; the user then merges or
//! discards its changes.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::agent::{Agent, Compaction, Event, Events, Inbox, Outcome};
use crate::client::Client;
use crate::config::Config;
use crate::message::{Message, Usage};
use crate::permissions::SessionGrants;
use crate::plugins::hooks::Hooks;
use crate::tool::{BoxFuture, Effect, Request, Tool, ToolContext, ToolOutput};
use crate::undo::Undo;
use crate::worktree::{self, Worktree};
use crate::{Error, Result, git, paths};

const SUBAGENT_PROMPT: &str = "You are a subagent of Prodip, a coding agent. Do the task you are \
given with the tools, then answer with what the main agent needs: findings, file paths and line \
numbers, or what you changed. Be brief; your answer is all the main agent sees. Work only inside \
the project folder below, and do not commit: the user reviews your changes.";

/// Subagent types meant only to look around; they work in the project itself.
const LOOKING_KINDS: &[&str] = &["explore"];

pub struct Delegate {
    pub client: Client,
    pub config: Arc<Config>,
    /// The subagent's tools: the main tools without `delegate`, so subagents
    /// cannot start subagents.
    pub tools: Vec<Arc<dyn Tool>>,
    pub hooks: Arc<Hooks>,
    pub events: Events,
}

impl Tool for Delegate {
    fn name(&self) -> &'static str {
        "delegate"
    }

    fn description(&self) -> &'static str {
        "Give a self-contained task (such as a broad search) to a subagent and get its answer. \
type picks the model from config subagent_models."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "task": { "type": "string" },
                "type": { "type": "string", "description": "Subagent type, such as explore" },
            },
            "required": ["task"],
        })
    }

    fn request(&self, arguments: &Value) -> Request {
        Request {
            tool: "Delegate".to_string(),
            subject: arguments
                .get("task")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            effect: Effect::ReadOnly,
        }
    }

    fn run<'a>(&'a self, arguments: Value, context: &'a ToolContext) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let Some(task) = arguments.get("task").and_then(Value::as_str) else {
                return ToolOutput::error("missing the string argument \"task\"");
            };
            let kind = arguments
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("general");
            match self.run_subagent(task, kind, context).await {
                Ok(output) => output,
                Err(error) => ToolOutput::error(format!("The subagent failed: {error}")),
            }
        })
    }
}

impl Delegate {
    async fn run_subagent(
        &self,
        task: &str,
        kind: &str,
        context: &ToolContext,
    ) -> Result<ToolOutput> {
        let id = short_id()?;
        let name = branch_safe(kind);
        let (worktree, project_dir) = place_for(kind, &name, &id, &context.project_dir).await?;
        let task = in_place(task, &context.project_dir, &project_dir);
        let task = task.as_str();
        let (sender, receiver) = mpsc::unbounded_channel();
        // Questions reach the user through `forward_events` when the main
        // agent has a user to ask.
        let subagent_context = ToolContext {
            events: context.events.as_ref().map(|_| sender.clone()),
            project_dir,
            ..context.clone()
        };
        let mut subagent = self.subagent(kind, subagent_context);
        self.events
            .send(Event::SubagentStarted {
                id: id.clone(),
                name,
                task: task.to_string(),
                model: subagent.model.clone(),
            })
            .ok();
        let forwarding = tokio::spawn(forward_events(receiver, id.clone(), self.events.clone()));
        let result = subagent.send(Message::user(task), &sender).await;
        // The forwarding ends once every sender is gone, the one in the
        // subagent's tool context included.
        subagent.context.events = None;
        drop(sender);
        forwarding.await.ok();
        let worktree = keep_if_changed(worktree).await?;
        let output = tool_output(result, &subagent.messages, worktree.as_ref());
        self.events
            .send(Event::SubagentFinished {
                id,
                answer: output.text.clone(),
                usage: total_usage(&subagent),
                worktree,
            })
            .ok();
        Ok(output)
    }

    /// A subagent of type `kind` with its own tool context.
    fn subagent(&self, kind: &str, context: ToolContext) -> Agent {
        let model = self
            .config
            .subagent_models
            .get(kind)
            .unwrap_or(&self.config.model)
            .clone();
        Agent {
            client: self.client.clone(),
            config: Arc::clone(&self.config),
            model,
            tools: self.tools.clone(),
            hooks: Arc::clone(&self.hooks),
            grants: SessionGrants::new(),
            mode: self.config.permissions.mode,
            system_prompt: format!(
                "{SUBAGENT_PROMPT}\n\nProject folder: {}",
                context.project_dir.display()
            ),
            context,
            messages: Vec::new(),
            session: None,
            context_window: None,
            last_prompt_tokens: 0,
            compaction: Compaction::Ready,
            usage_by_model: BTreeMap::new(),
            routed_providers: BTreeMap::new(),
            undo: Undo::Off,
            turn_checkpoint: None,
            inbox: Inbox::default(),
        }
    }
}

/// The task with paths into the project pointing at `folder` instead. The
/// main agent often names files by their absolute path; in a worktree those
/// must lead to the worktree's copy, or the edits would bypass it.
fn in_place(task: &str, project_dir: &Path, folder: &Path) -> String {
    task.replace(
        &project_dir.display().to_string(),
        &folder.display().to_string(),
    )
}

/// Where the subagent works: a new worktree on `agent/<name>-<id>` for a
/// kind that may edit files in a repository, else the project itself.
async fn place_for(
    kind: &str,
    name: &str,
    id: &str,
    project_dir: &Path,
) -> Result<(Option<Worktree>, PathBuf)> {
    if LOOKING_KINDS.contains(&kind) || !git::is_repository(project_dir).await {
        return Ok((None, project_dir.to_path_buf()));
    }
    let path = paths::data_dir()?
        .join("worktrees")
        .join(format!("{name}-{id}"));
    let branch = format!("agent/{name}-{id}");
    let (worktree, inside) = worktree::create(project_dir, &path, &branch).await?;
    Ok((Some(worktree), inside))
}

/// The worktree when the subagent changed something; an unchanged one is
/// removed, as there is nothing to merge.
async fn keep_if_changed(worktree: Option<Worktree>) -> Result<Option<Worktree>> {
    let Some(worktree) = worktree else {
        return Ok(None);
    };
    if worktree::diff(&worktree).await?.is_empty() {
        worktree::discard(&worktree).await?;
        return Ok(None);
    }
    Ok(Some(worktree))
}

/// Passes every event on, marked with the subagent's id.
async fn forward_events(mut receiver: mpsc::UnboundedReceiver<Event>, id: String, events: Events) {
    while let Some(event) = receiver.recv().await {
        let wrapped = Event::Subagent {
            id: id.clone(),
            event: Box::new(event),
        };
        events.send(wrapped).ok();
    }
}

/// What the main agent hears: the answer, or why there is none.
fn tool_output(
    result: Result<Outcome>,
    messages: &[Message],
    worktree: Option<&Worktree>,
) -> ToolOutput {
    match result {
        Ok(Outcome::Answered) => ToolOutput::text(answer_for_model(messages, worktree)),
        Ok(outcome) => ToolOutput::error(format!("The subagent stopped: {outcome:?}")),
        Err(error) => ToolOutput::error(format!("The subagent failed: {error}")),
    }
}

fn answer_for_model(messages: &[Message], worktree: Option<&Worktree>) -> String {
    let mut answer = messages.last().map(Message::text).unwrap_or_default();
    if let Some(worktree) = worktree {
        let _ = write!(
            answer,
            "\n\n(The subagent worked in the git worktree {} on branch {}. Its changes are not in \
             the project yet. When this turn ends, Prodip shows them to the user, who merges or \
             discards them; do not redo the change or retry the task.)",
            worktree.path.display(),
            worktree.branch
        );
    }
    answer
}

fn total_usage(subagent: &Agent) -> Usage {
    let mut total = Usage::default();
    for usage in subagent.usage_by_model.values() {
        total += *usage;
    }
    total
}

/// Six random hex digits, such as `3fa9c1`.
fn short_id() -> Result<String> {
    let mut bytes = [0_u8; 3];
    aws_lc_rs::rand::fill(&mut bytes).map_err(|_| Error::new("the system gave no random bytes"))?;
    let mut id = String::new();
    for byte in bytes {
        let _ = write!(id, "{byte:02x}");
    }
    Ok(id)
}

/// The subagent type as a branch and folder name: letters, digits and `-`.
fn branch_safe(kind: &str) -> String {
    let name: String = kind
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect();
    if name.trim_matches('-').is_empty() {
        return "general".to_string();
    }
    name
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::config::SandboxConfig;
    use crate::test_server::serve_sequence;

    #[test]
    fn paths_in_the_task_lead_into_the_worktree() {
        let task = in_place(
            "Edit /work/app/src/main.rs and /work/app/README.md",
            Path::new("/work/app"),
            Path::new("/data/worktrees/general-1a2b3c"),
        );
        assert_eq!(
            task,
            "Edit /data/worktrees/general-1a2b3c/src/main.rs and /data/worktrees/general-1a2b3c/README.md"
        );
    }

    fn stream(delta: &Value) -> String {
        let fragment = json!({ "choices": [{ "delta": delta }] });
        format!("data: {fragment}\n\ndata: [DONE]\n\n")
    }

    /// Runs a `general` subagent that writes `new.txt` in `project` and
    /// answers; returns the main agent's events.
    async fn delegate_writing(project: &Path) -> Vec<Event> {
        let write_call = json!({ "tool_calls": [{ "index": 0, "id": "c1", "function": { "name": "write", "arguments": "{\"path\":\"new.txt\",\"content\":\"x\"}" } }] });
        let url = serve_sequence(vec![
            stream(&write_call),
            stream(&json!({ "content": "Wrote it." })),
        ])
        .await;
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let delegate = Delegate {
            client: Client::with_key(&url, "test".into()),
            config: Arc::new(Config::default()),
            tools: crate::tools::built_in(10_000, 10),
            hooks: Arc::new(Hooks::load(&BTreeMap::new(), &[]).unwrap()),
            events: sender,
        };
        let context = ToolContext {
            project_dir: project.to_path_buf(),
            session_dir: project.join("files"),
            sandbox: SandboxConfig {
                enabled: false,
                ..SandboxConfig::default()
            },
            // As on screen: a channel the subagent's questions can go to.
            events: Some(mpsc::unbounded_channel().0),
        };
        let run = delegate.run(
            json!({ "task": "write new.txt", "type": "general" }),
            &context,
        );
        let output = tokio::time::timeout(std::time::Duration::from_secs(10), run)
            .await
            .expect("the delegate returned");
        assert!(output.text.starts_with("Wrote it."), "{}", output.text);
        drop(delegate);
        let mut events = Vec::new();
        while let Some(event) = receiver.recv().await {
            events.push(event);
        }
        events
    }

    fn temp_project(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("prodip-delegate-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn every_subagent_event_reaches_the_screen_wrapped() {
        let project = temp_project("events");
        let events = delegate_writing(&project).await;
        assert!(matches!(&events[0], Event::SubagentStarted { name, .. } if name == "general"));
        let wrapped_text = events.iter().any(|event| {
            matches!(event, Event::Subagent { event, .. } if matches!(**event, Event::Text(ref text) if text == "Wrote it."))
        });
        assert!(wrapped_text);
        let Some(Event::SubagentFinished { worktree, .. }) = events.last() else {
            panic!("no SubagentFinished: {events:?}");
        };
        assert_eq!(*worktree, None, "outside a repository it works in place");
        assert!(project.join("new.txt").exists());
        fs::remove_dir_all(&project).unwrap();
    }

    #[tokio::test]
    async fn in_a_repository_changes_wait_in_a_worktree() {
        let project = temp_project("worktree");
        git::init_test_repository(&project).await;
        fs::write(project.join("a.txt"), "a").unwrap();
        git::run(&project, &[], &["add", "."]).await.unwrap();
        git::run(&project, &[], &["commit", "--quiet", "-m", "start"])
            .await
            .unwrap();
        let events = delegate_writing(&project).await;
        let Some(Event::SubagentFinished {
            worktree: Some(worktree),
            ..
        }) = events.last()
        else {
            panic!("no worktree: {events:?}");
        };
        assert!(worktree.branch.starts_with("agent/general-"));
        assert!(!project.join("new.txt").exists());
        assert!(worktree::diff(worktree).await.unwrap().contains("new.txt"));
        worktree::merge(worktree).await.unwrap();
        assert!(project.join("new.txt").exists());
        fs::remove_dir_all(&project).unwrap();
    }
}
