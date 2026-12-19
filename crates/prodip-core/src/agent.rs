//! The agent loop: send the conversation to the model, run the tools it asks
//! for, send the results back, and repeat until it answers in plain text.
//! Every step is saved to the session and reported to the screen as an
//! `Event` the moment it happens.

use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::chat::{ChatRequest, Delta};
use crate::config::{self, Config, Mode, ModelOptions};
use crate::message::{Message, Part, Role, ToolCall, Usage};
use crate::openrouter::Client;
use crate::permissions::{self, Decision, SessionGrants, Suggestion};
use crate::plugins::hooks::{HookEvent, HookOutcome, Hooks};
use crate::session::Session;
use crate::tool::{Effect, Request, Tool, ToolContext, ToolOutput};
use crate::tools::resolve_path;
use crate::{Error, Result, compact, prompt};

/// What the screen hears about a run, in order.
#[derive(Debug)]
pub enum Event {
    Text(String),
    Reasoning(String),
    ToolStarted(ToolCall),
    ToolFinished {
        call_id: String,
        output: ToolOutput,
    },
    /// The run waits until the screen sends an answer back.
    PermissionNeeded {
        call: ToolCall,
        request: Request,
        reply: oneshot::Sender<Approval>,
    },
    Usage(Usage),
    /// Something the user should know that is not part of the answer, such as
    /// a hook's warning.
    Notice(String),
    /// The conversation was compacted; the usage is the summary's.
    Compacted(Usage),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approval {
    Once,
    /// Yes, and don't ask again for calls the rule matches.
    Always(Suggestion),
    Deny,
}

pub type Events = mpsc::UnboundedSender<Event>;

pub struct Agent {
    pub client: Client,
    pub config: Arc<Config>,
    pub model: String,
    pub tools: Vec<Arc<dyn Tool>>,
    pub hooks: Arc<Hooks>,
    pub grants: SessionGrants,
    pub mode: Mode,
    pub context: ToolContext,
    pub system_prompt: String,
    pub messages: Vec<Message>,
    /// None for a subagent, whose steps are not saved on their own.
    pub session: Option<Session>,
    /// The model's context window in tokens, read when first needed; 0 when
    /// it could not be read, which turns automatic compaction off.
    pub context_window: Option<u64>,
    /// The prompt size of the last model call; 0 after a compaction.
    pub last_prompt_tokens: u64,
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Answered,
    /// The user denied a call, so the run stopped to let them redirect it.
    Denied,
    StepLimit,
    Blocked(String),
}

impl Agent {
    /// Runs one user message to the end.
    ///
    /// # Errors
    /// Fails when the model cannot be reached or the session cannot be written.
    pub async fn send(&mut self, user_message: Message, events: &Events) -> Result<Outcome> {
        self.close_interrupted_calls()?;
        let payload = json!({ "event": "before-message", "prompt": user_message.text() });
        if let HookOutcome::Block { reason } = self
            .run_hook(HookEvent::BeforeMessage, &payload, events)
            .await
        {
            return Ok(Outcome::Blocked(reason));
        }
        self.compact_if_due(events).await?;
        self.record(with_date(user_message))?;
        for step in 0..self.config.limits.max_steps {
            if step > 0 {
                self.compact_if_due(events).await?;
            }
            let answer = self.ask_model(events).await?;
            let calls = answer.tool_calls.clone();
            self.record(answer)?;
            if calls.is_empty() {
                self.run_hook(
                    HookEvent::AfterRun,
                    &json!({ "event": "after-run" }),
                    events,
                )
                .await;
                return Ok(Outcome::Answered);
            }
            if self.run_calls(&calls, events).await? == Outcome::Denied {
                return Ok(Outcome::Denied);
            }
        }
        events
            .send(Event::Notice(format!(
                "Stopped after {} model calls (limits.max_steps).",
                self.config.limits.max_steps
            )))
            .ok();
        Ok(Outcome::StepLimit)
    }

    /// Replaces the conversation with a summary written by the background
    /// model, or the main model when none is set.
    ///
    /// # Errors
    /// Fails when there is nothing to compact, the model cannot be reached,
    /// or the session cannot be written.
    pub async fn compact(&mut self, focus: Option<&str>, events: &Events) -> Result<()> {
        self.close_interrupted_calls()?;
        if self.messages.is_empty() {
            return Err(Error::new("nothing to compact yet"));
        }
        let model = self
            .config
            .background_model
            .clone()
            .unwrap_or_else(|| self.model.clone());
        let request = compact::summary_request(&self.messages, focus);
        let summary =
            compact::summarize(&self.client, &model, &self.config.openrouter, &request).await?;
        events.send(Event::Compacted(summary.usage)).ok();
        if let Some(session) = &mut self.session {
            session.append_compaction(&summary.text)?;
            session.append_usage(&summary.usage)?;
        }
        self.messages = vec![compact::summary_message(&summary.text)];
        self.last_prompt_tokens = 0;
        Ok(())
    }

    async fn compact_if_due(&mut self, events: &Events) -> Result<()> {
        let settings = &self.config.compact;
        if !settings.auto || self.last_prompt_tokens == 0 {
            return Ok(());
        }
        let at_percent = settings.at_percent;
        let window = self.context_window(events).await;
        if !compact::is_due(self.last_prompt_tokens, window, at_percent) {
            return Ok(());
        }
        events
            .send(Event::Notice(format!(
                "Compacting: the prompt filled {at_percent}% of the context window."
            )))
            .ok();
        self.compact(None, events).await
    }

    /// The configured window, else the one `OpenRouter` gives, read once.
    pub async fn context_window(&mut self, events: &Events) -> u64 {
        if let Some(window) = self.context_window.or(self.config.compact.context_window) {
            return window;
        }
        let window = match compact::context_window(&self.client, &self.model).await {
            Ok(window) => window,
            Err(error) => {
                let notice = format!("Automatic compaction is off for this session: {error}");
                events.send(Event::Notice(notice)).ok();
                0
            }
        };
        self.context_window = Some(window);
        window
    }

    /// The system prompt and tool schemas, roughly counted.
    #[must_use]
    pub fn estimated_prompt_tokens(&self) -> u64 {
        let mut text = self.system_prompt.clone();
        for tool in &self.tools {
            text.push_str(tool.description());
            text.push_str(&tool.parameters().to_string());
        }
        prompt::estimate_tokens(&text)
    }

    async fn ask_model(&mut self, events: &Events) -> Result<Message> {
        let mut conversation = vec![Message::system(&self.system_prompt)];
        conversation.extend(self.messages.iter().cloned());
        let options = self
            .config
            .models
            .get(&self.model)
            .cloned()
            .unwrap_or_else(ModelOptions::default);
        let request = ChatRequest {
            model: &self.model,
            messages: &conversation,
            tools: &self.tools,
            options: &options,
            routing: &self.config.openrouter,
        };
        let answer = self
            .client
            .chat(&request, |delta| {
                let event = match delta {
                    Delta::Text(text) => Event::Text(text),
                    Delta::Reasoning(text) => Event::Reasoning(text),
                };
                events.send(event).ok();
            })
            .await?;
        events.send(Event::Usage(answer.usage)).ok();
        self.last_prompt_tokens = answer.usage.prompt_tokens;
        if let Some(session) = &mut self.session {
            session.append_usage(&answer.usage)?;
        }
        Ok(answer.message)
    }

    /// Runs each call in order. Every call gets a result message, even after a
    /// denial, because the API refuses a conversation with unanswered calls.
    async fn run_calls(&mut self, calls: &[ToolCall], events: &Events) -> Result<Outcome> {
        let mut outcome = Outcome::Answered;
        let mut images = Vec::new();
        for call in calls {
            let result = if outcome == Outcome::Denied {
                CallResult::Ran(ToolOutput::error(
                    "Not run: the user denied an earlier call.",
                ))
            } else {
                self.run_call(call, events).await
            };
            let output = match result {
                CallResult::Ran(output) => output,
                CallResult::DeniedByUser => {
                    outcome = Outcome::Denied;
                    ToolOutput::error(
                        "The user denied this call. Stop and wait for their instructions.",
                    )
                }
            };
            images.extend(output.images.iter().cloned());
            self.record(Message::tool_result(&call.id, &output.text))?;
        }
        // Tool messages carry text only, so pictures go in a user message after them.
        if !images.is_empty() {
            let mut message = Message::user("Images from the tool calls above:");
            message.parts.extend(images);
            self.record(message)?;
        }
        Ok(outcome)
    }

    async fn run_call(&mut self, call: &ToolCall, events: &Events) -> CallResult {
        let (tool, arguments) = match self.parse_call(call) {
            Ok(parsed) => parsed,
            Err(output) => return CallResult::Ran(output),
        };
        let request = absolute_subject(tool.request(&arguments), &self.context.project_dir);
        match self.check_permission(call, &request, events).await {
            Gate::Run => {}
            Gate::Refuse(output) => return CallResult::Ran(output),
            Gate::DeniedByUser => return CallResult::DeniedByUser,
        }
        let payload = json!({ "event": "before-tool", "tool": call.name, "arguments": arguments });
        if let HookOutcome::Block { reason } =
            self.run_hook(HookEvent::BeforeTool, &payload, events).await
        {
            return CallResult::Ran(ToolOutput::error(format!("Blocked by a hook: {reason}")));
        }
        events.send(Event::ToolStarted(call.clone())).ok();
        let output = tool.run(arguments.clone(), &self.context).await;
        events
            .send(Event::ToolFinished {
                call_id: call.id.clone(),
                output: output.clone(),
            })
            .ok();
        // MCP tools and network calls bring in text the user did not write.
        if request.effect == Effect::Network || call.name.starts_with("mcp__") {
            self.grants.mark_outside_content();
        }
        let payload = json!({ "event": "after-tool", "tool": call.name, "arguments": arguments, "output": output.text, "is_error": output.is_error });
        self.run_hook(HookEvent::AfterTool, &payload, events).await;
        CallResult::Ran(output)
    }

    /// The tool a call names and its parsed arguments, or the error for the model.
    fn parse_call(
        &self,
        call: &ToolCall,
    ) -> std::result::Result<(Arc<dyn Tool>, Value), ToolOutput> {
        let tool = self
            .tools
            .iter()
            .find(|tool| tool.name() == call.name)
            .cloned()
            .ok_or_else(|| ToolOutput::error(format!("There is no tool named {}.", call.name)))?;
        let text = if call.arguments.is_empty() {
            "{}"
        } else {
            &call.arguments
        };
        let arguments = serde_json::from_str(text).map_err(|error| {
            ToolOutput::error(format!("The arguments are not valid JSON: {error}"))
        })?;
        Ok((tool, arguments))
    }

    async fn check_permission(
        &mut self,
        call: &ToolCall,
        request: &Request,
        events: &Events,
    ) -> Gate {
        let mut permissions = self.config.permissions.clone();
        permissions.mode = self.mode;
        match permissions::decide(
            request,
            &permissions,
            &self.grants,
            &self.context.project_dir,
        ) {
            Decision::Allow => Gate::Run,
            Decision::Deny(reason) => Gate::Refuse(ToolOutput::error(format!("Denied: {reason}"))),
            Decision::Ask => self.ask_user(call, request, events).await,
        }
    }

    async fn ask_user(&mut self, call: &ToolCall, request: &Request, events: &Events) -> Gate {
        let (reply, answer) = oneshot::channel();
        events
            .send(Event::PermissionNeeded {
                call: call.clone(),
                request: request.clone(),
                reply,
            })
            .ok();
        match answer.await.unwrap_or(Approval::Deny) {
            Approval::Once => Gate::Run,
            Approval::Always(suggestion) => {
                self.allow_from_now_on(suggestion, events);
                Gate::Run
            }
            Approval::Deny => Gate::DeniedByUser,
        }
    }

    fn allow_from_now_on(&mut self, suggestion: Suggestion, events: &Events) {
        if suggestion.keep
            && let Err(error) =
                config::add_local_allow_rule(&self.context.project_dir, &suggestion.rule)
        {
            events
                .send(Event::Notice(format!("The rule was not saved: {error}")))
                .ok();
        }
        self.grants.allow(suggestion.rule);
    }

    async fn run_hook(&self, event: HookEvent, payload: &Value, events: &Events) -> HookOutcome {
        let outcome = self.hooks.run(event, payload).await;
        if let HookOutcome::Continue { warnings } = &outcome {
            for warning in warnings {
                events.send(Event::Notice(format!("hook: {warning}"))).ok();
            }
        }
        outcome
    }

    /// A run stopped with Esc can leave calls without results. Answer them so
    /// the next request is valid.
    fn close_interrupted_calls(&mut self) -> Result<()> {
        let Some(last_call_message) = self
            .messages
            .iter()
            .rposition(|message| !message.tool_calls.is_empty())
        else {
            return Ok(());
        };
        let answered: Vec<String> = self.messages[last_call_message..]
            .iter()
            .filter_map(|message| message.tool_call_id.clone())
            .collect();
        let unanswered: Vec<String> = self.messages[last_call_message]
            .tool_calls
            .iter()
            .filter(|call| !answered.contains(&call.id))
            .map(|call| call.id.clone())
            .collect();
        for call_id in unanswered {
            self.record(Message::tool_result(call_id, "Stopped by the user."))?;
        }
        Ok(())
    }

    fn record(&mut self, message: Message) -> Result<()> {
        if let Some(session) = &mut self.session {
            session.append_message(&message)?;
        }
        self.messages.push(message);
        Ok(())
    }
}

/// What became of one tool call.
enum CallResult {
    Ran(ToolOutput),
    /// The user said no; the run stops so they can redirect it.
    DeniedByUser,
}

/// The permission check's verdict on one call.
enum Gate {
    Run,
    /// Not run, with the reason for the model (a deny rule, plan mode).
    Refuse(ToolOutput),
    DeniedByUser,
}

/// File rules match absolute paths, so a relative path argument is made
/// absolute under the project first.
fn absolute_subject(mut request: Request, project_dir: &Path) -> Request {
    if matches!(request.tool.as_str(), "Read" | "Edit") && !request.subject.is_empty() {
        request.subject = resolve_path(&request.subject, project_dir)
            .display()
            .to_string();
    }
    request
}

fn with_date(mut message: Message) -> Message {
    if message.role != Role::User {
        return message;
    }
    message.parts.insert(
        0,
        Part::Text {
            text: format!("{} ", prompt::date_line(SystemTime::now())),
        },
    );
    message
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::config::SandboxConfig;
    use crate::test_server::serve_sequence;

    fn tool_call_stream(id: &str, name: &str, arguments: &str) -> String {
        let fragment = json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": id, "function": { "name": name, "arguments": arguments } }] } }] });
        format!("data: {fragment}\n\ndata: [DONE]\n\n")
    }

    fn text_stream(text: &str) -> String {
        let fragment = json!({ "choices": [{ "delta": { "content": text } }] });
        format!("data: {fragment}\n\ndata: [DONE]\n\n")
    }

    fn agent_for(url: &str, project_dir: &Path) -> Agent {
        Agent {
            client: Client::with_key(url, "test".into()),
            config: Arc::new(Config::default()),
            model: "m/x".into(),
            tools: crate::tools::built_in(10_000, 10),
            hooks: Arc::new(Hooks::load(&BTreeMap::new(), &[]).unwrap()),
            grants: SessionGrants::new(),
            mode: Mode::Default,
            context: ToolContext {
                project_dir: project_dir.to_path_buf(),
                session_dir: project_dir.join("files"),
                sandbox: SandboxConfig {
                    enabled: false,
                    ..SandboxConfig::default()
                },
            },
            system_prompt: "test".into(),
            messages: Vec::new(),
            session: None,
            context_window: None,
            last_prompt_tokens: 0,
        }
    }

    fn temp_project(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("prodip-agent-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn a_read_only_call_runs_and_its_result_goes_back_to_the_model() {
        let project = temp_project("read");
        std::fs::write(project.join("a.md"), "hello from a.md").unwrap();
        let url = serve_sequence(vec![
            tool_call_stream("call_1", "read", "{\"path\":\"a.md\"}"),
            text_stream("It says hello."),
        ])
        .await;
        let mut agent = agent_for(&url, &project);
        let (sender, _receiver) = mpsc::unbounded_channel();
        let outcome = agent
            .send(Message::user("what is in a.md?"), &sender)
            .await
            .unwrap();
        assert_eq!(outcome, Outcome::Answered);
        let roles: Vec<Role> = agent.messages.iter().map(|message| message.role).collect();
        assert_eq!(
            roles,
            [Role::User, Role::Assistant, Role::Tool, Role::Assistant]
        );
        assert!(agent.messages[2].text().contains("hello from a.md"));
        assert_eq!(agent.messages[3].text(), "It says hello.");
        std::fs::remove_dir_all(&project).unwrap();
    }

    async fn deny_every_permission(mut receiver: mpsc::UnboundedReceiver<Event>) {
        while let Some(event) = receiver.recv().await {
            if let Event::PermissionNeeded { reply, .. } = event {
                reply.send(Approval::Deny).unwrap();
            }
        }
    }

    #[tokio::test]
    async fn a_denied_command_stops_the_run_and_is_answered() {
        let project = temp_project("deny");
        let url = serve_sequence(vec![tool_call_stream(
            "call_1",
            "bash",
            "{\"command\":\"touch x\"}",
        )])
        .await;
        let mut agent = agent_for(&url, &project);
        let (sender, receiver) = mpsc::unbounded_channel();
        tokio::spawn(deny_every_permission(receiver));
        let outcome = agent.send(Message::user("make x"), &sender).await.unwrap();
        assert_eq!(outcome, Outcome::Denied);
        assert!(agent.messages[2].text().contains("denied"));
        assert!(!project.join("x").exists());
        std::fs::remove_dir_all(&project).unwrap();
    }

    #[test]
    fn interrupted_calls_get_an_answer_before_the_next_run() {
        let mut agent = agent_for("http://unused", Path::new("/tmp"));
        let call = ToolCall {
            id: "c1".into(),
            name: "bash".into(),
            arguments: "{}".into(),
        };
        agent.messages.push(Message::assistant("", vec![call]));
        agent.close_interrupted_calls().unwrap();
        assert_eq!(agent.messages[1].tool_call_id.as_deref(), Some("c1"));
    }
}
