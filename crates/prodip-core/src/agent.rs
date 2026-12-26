//! The agent loop: send the conversation to the model, run the tools it asks
//! for, send the results back, and repeat until it answers in plain text.
//! Every step is saved to the session and reported to the screen as an
//! `Event` the moment it happens.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::auto_commit::{self, Changes};
use crate::chat::{Answer, ChatRequest, Delta};
use crate::client::Client;
use crate::config::{self, Config, Mode, ModelOptions, PermissionsConfig};
use crate::message::{Message, Part, Role, ToolCall, Usage};
use crate::permissions::{self, Decision, SessionGrants, Suggestion};
use crate::plugins::hooks::{HookEvent, HookOutcome, Hooks};
use crate::question::Question;
use crate::reviewer::{self, Verdict};
use crate::session::Session;
use crate::tool::{Effect, Request, Tool, ToolContext, ToolOutput};
use crate::tools::resolve_path;
use crate::undo::Undo;
use crate::worktree::Worktree;
use crate::{Error, Result, compact, prompt, title, tools};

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
    /// The model asks the user to choose. The reply holds one answer per
    /// question, several choices joined with ", "; `None` when the user
    /// dismissed the questions.
    Question {
        questions: Vec<Question>,
        reply: oneshot::Sender<Option<Vec<String>>>,
    },
    /// The session got a title.
    Title(String),
    /// A message from another session entered the conversation.
    PeerMessage {
        from: String,
        text: String,
    },
    /// A subagent began a task.
    SubagentStarted {
        id: String,
        /// The subagent type, such as `general` or `explore`.
        name: String,
        task: String,
        model: String,
    },
    /// One event of a subagent, text included. A wrapped permission request
    /// or question still waits for its reply.
    Subagent {
        id: String,
        event: Box<Event>,
    },
    /// A subagent ended. `worktree` holds its changes when it worked in a
    /// git worktree and changed something: show `worktree::diff`, then
    /// `worktree::merge` or `worktree::discard`.
    SubagentFinished {
        id: String,
        answer: String,
        usage: Usage,
        worktree: Option<Worktree>,
    },
    /// A checkpoint of the project was taken before the turn's first change;
    /// `Checkpoints::restore` with this id puts the files back.
    Checkpoint {
        id: String,
        label: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approval {
    Once,
    /// Yes, and don't ask again for calls the rule matches.
    Always(Suggestion),
    Deny,
}

pub type Events = mpsc::UnboundedSender<Event>;

/// A message from another running session, waiting to enter the
/// conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerMessage {
    pub from: String,
    pub text: String,
}

/// Messages the screen received from other sessions. The agent adds them to
/// the conversation before its next model call.
pub type Inbox = Arc<Mutex<Vec<PeerMessage>>>;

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
    pub compaction: Compaction,
    /// Usage summed per model over chat calls, compactions and titles, for
    /// `/cost`. A subagent's usage stays in the subagent.
    pub usage_by_model: BTreeMap<String, Usage>,
    /// Model id to the `OpenRouter` upstream provider that served its first
    /// answer this session; later calls ask for it first, so its prompt
    /// cache keeps working. See `routed_provider`.
    pub routed_providers: BTreeMap<String, String>,
    pub undo: Undo,
    /// The checkpoint taken in the current turn, if it changed anything yet.
    pub turn_checkpoint: Option<String>,
    pub inbox: Inbox,
}

/// Where automatic compaction stands in a session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Compaction {
    #[default]
    Ready,
    /// Compacted; the next prompt holds only the summary and the request.
    JustCompacted,
    /// That prompt alone filled the threshold, so compacting cannot help.
    Off,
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
    /// Runs one user message to the end, then commits what it changed when
    /// `git.auto_commit` is on.
    ///
    /// # Errors
    /// Fails when the model cannot be reached or the session cannot be written.
    pub async fn send(&mut self, user_message: Message, events: &Events) -> Result<Outcome> {
        self.turn_checkpoint = None;
        let outcome = self.run_turn(user_message, events).await?;
        self.commit_turn(events).await;
        Ok(outcome)
    }

    /// Runs a `!` command the user typed. The model is not asked, but the
    /// command and its output join the conversation, so the next message can
    /// refer to them.
    ///
    /// # Errors
    /// Fails when the session cannot be written.
    pub async fn run_user_command(&mut self, command: &str, events: &Events) -> Result<()> {
        self.close_interrupted_calls()?;
        let call = ToolCall {
            id: format!("user-{}", self.messages.len()),
            name: "!".to_string(),
            arguments: json!({ "command": command }).to_string(),
        };
        events.send(Event::ToolStarted(call.clone())).ok();
        let output = tools::run_for_user(command, &self.context.project_dir)
            .await
            .unwrap_or_else(|error| ToolOutput::error(error.to_string()));
        let shown = tools::cut_to_limit(
            output.text.clone(),
            self.config.limits.tool_output_chars,
            "The user saw all of it.",
        );
        events
            .send(Event::ToolFinished {
                call_id: call.id,
                output,
            })
            .ok();
        self.record(Message::user(format!(
            "I ran this command myself:\n$ {command}\n{shown}"
        )))
    }

    async fn run_turn(&mut self, user_message: Message, events: &Events) -> Result<Outcome> {
        self.close_interrupted_calls()?;
        let payload = json!({ "event": "before-message", "prompt": user_message.text() });
        if let HookOutcome::Block { reason } = self
            .run_hook(HookEvent::BeforeMessage, &payload, events)
            .await
        {
            return Ok(Outcome::Blocked(reason));
        }
        self.compact_if_due(events).await?;
        let request = with_date(user_message);
        self.record(request.clone())?;
        for step in 0..self.config.limits.max_steps {
            // The summary stands for the whole turn so far, but the model
            // needs the request itself to go on with it.
            if step > 0 && self.compact_if_due(events).await? {
                self.record(compact::resumed_request(&request))?;
            }
            let answer = self.ask_model(events).await?;
            let calls = answer.tool_calls.clone();
            self.record(answer)?;
            if calls.is_empty() {
                self.finish_run(events).await;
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

    /// Makes the files a call is about to change restorable. When that
    /// fails, checkpoints stop for the session with one notice; the turn
    /// goes on.
    async fn checkpoint_before(&mut self, request: &Request, events: &Events) {
        let changes_files = matches!(request.tool.as_str(), "Edit" | "Bash");
        if !changes_files {
            return;
        }
        if let Err(error) = self.take_checkpoint(request, events).await {
            self.undo = Undo::Off;
            let notice = format!("Checkpoints are off for this session: {error}");
            events.send(Event::Notice(notice)).ok();
        }
    }

    /// A snapshot of the project before the turn's first change, or a copy
    /// of each file before an edit tool changes it.
    async fn take_checkpoint(&mut self, request: &Request, events: &Events) -> Result<()> {
        if let Some(notice) = self.undo.decide(&self.context.project_dir).await? {
            events.send(Event::Notice(notice)).ok();
        }
        let label = format!(
            "before {}: {}",
            request.tool,
            compact::cut(&request.subject, 60)
        );
        match &self.undo {
            Undo::Project(checkpoints) if self.turn_checkpoint.is_none() => {
                let id = checkpoints.take(&label).await?;
                self.turn_checkpoint = Some(id.clone());
                events.send(Event::Checkpoint { id, label }).ok();
            }
            Undo::Edits(history) if request.tool == "Edit" => {
                let file = Path::new(&request.subject);
                // The edit itself fails on a folder and says so.
                if file.is_dir() {
                    return Ok(());
                }
                let id = match &self.turn_checkpoint {
                    Some(id) => id.clone(),
                    None => history.start(&label)?,
                };
                history.save(&id, file)?;
                self.turn_checkpoint = Some(id);
            }
            _ => {}
        }
        Ok(())
    }

    /// Commits the files this turn changed, when `git.auto_commit` is on
    /// and the project is a git repository. A failure is only a notice.
    async fn commit_turn(&mut self, events: &Events) {
        if !self.config.git.auto_commit {
            return;
        }
        let (Undo::Project(checkpoints), Some(id)) = (&self.undo, &self.turn_checkpoint) else {
            return;
        };
        let model = self.background_model();
        let result = async {
            let files = checkpoints.changed_since(id).await?;
            let diff = checkpoints.diff_since(id).await?;
            let changes = Changes {
                project_dir: &self.context.project_dir,
                files: &files,
                diff: &diff,
                style: self.config.git.commit_message,
            };
            auto_commit::commit(&self.client, &model, &self.config.openrouter, &changes).await
        }
        .await;
        let notice = match result {
            Ok(None) => return,
            Ok(Some(commit)) => {
                self.add_usage(&model, commit.usage).ok();
                format!("Committed {}: {}", commit.hash, commit.message)
            }
            Err(error) => format!("The turn's changes were not committed: {error}"),
        };
        events.send(Event::Notice(notice)).ok();
    }

    /// What follows an answer: the after-run hook and the session title.
    async fn finish_run(&mut self, events: &Events) {
        self.run_hook(
            HookEvent::AfterRun,
            &json!({ "event": "after-run" }),
            events,
        )
        .await;
        self.name_session(events).await;
    }

    /// Replaces the conversation with a summary written by the background
    /// model.
    ///
    /// # Errors
    /// Fails when there is nothing to compact, the model cannot be reached,
    /// or the session cannot be written.
    pub async fn compact(&mut self, focus: Option<&str>, events: &Events) -> Result<()> {
        self.close_interrupted_calls()?;
        if self.messages.is_empty() {
            return Err(Error::new("nothing to compact yet"));
        }
        let model = self.background_model();
        let request = compact::summary_request(&self.messages, focus);
        let summary =
            compact::summarize(&self.client, &model, &self.config.openrouter, &request).await?;
        events.send(Event::Compacted(summary.usage)).ok();
        if let Some(session) = &mut self.session {
            session.append_compaction(&summary.text)?;
        }
        self.add_usage(&model, summary.usage)?;
        self.messages = vec![compact::summary_message(&summary.text)];
        self.last_prompt_tokens = 0;
        self.compaction = Compaction::JustCompacted;
        Ok(())
    }

    /// Compacts when the last prompt filled the configured share of the
    /// window; returns whether it did.
    async fn compact_if_due(&mut self, events: &Events) -> Result<bool> {
        let settings = &self.config.compact;
        if !settings.auto || self.last_prompt_tokens == 0 || self.compaction == Compaction::Off {
            return Ok(false);
        }
        let at_percent = settings.at_percent;
        let window = self.context_window(events).await;
        let followed_compaction = self.compaction == Compaction::JustCompacted;
        self.compaction = Compaction::Ready;
        if !compact::is_due(self.last_prompt_tokens, window, at_percent) {
            return Ok(false);
        }
        if followed_compaction {
            // Compacting again would only summarise the summary, in a loop.
            self.compaction = Compaction::Off;
            let notice = format!(
                "Automatic compaction is off for this session: the summary and the request \
                 alone fill {at_percent}% of the context window."
            );
            events.send(Event::Notice(notice)).ok();
            return Ok(false);
        }
        events
            .send(Event::Notice(format!(
                "Compacting: the prompt filled {at_percent}% of the context window."
            )))
            .ok();
        self.compact(None, events).await?;
        Ok(true)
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

    /// Gives a session without a title one, written by the background
    /// model. A failure is only a notice: the answer is already there.
    async fn name_session(&mut self, events: &Events) {
        let untitled = self
            .session
            .as_ref()
            .is_some_and(|session| !session.has_title());
        if !untitled {
            return;
        }
        let event = match self.write_title().await {
            Ok(title) => Event::Title(title),
            Err(error) => Event::Notice(format!("The session got no title: {error}")),
        };
        events.send(event).ok();
    }

    async fn write_title(&mut self) -> Result<String> {
        let model = self.background_model();
        let exchange = first_exchange(&self.messages);
        let title =
            title::generate(&self.client, &model, &self.config.openrouter, &exchange).await?;
        self.add_usage(&model, title.usage)?;
        if let Some(session) = &mut self.session {
            session.set_title(&title.text)?;
        }
        Ok(title.text)
    }

    /// The model for titles and summaries: the background model on
    /// `OpenRouter`, whose ids it names, else the conversation's own model.
    fn background_model(&self) -> String {
        if self.client.is_openrouter() {
            return self.config.background_model.clone();
        }
        self.model.clone()
    }

    /// Counts a model call for `/cost` and saves it to the session.
    fn add_usage(&mut self, model: &str, usage: Usage) -> Result<()> {
        *self.usage_by_model.entry(model.to_string()).or_default() += usage;
        if let Some(session) = &mut self.session {
            session.append_usage(&usage)?;
        }
        Ok(())
    }

    /// The upstream provider this session sticks to for the current model,
    /// for the status bar; `None` before its first answer, with chosen
    /// providers and off `OpenRouter`.
    #[must_use]
    pub fn routed_provider(&self) -> Option<&str> {
        self.routed_providers.get(&self.model).map(String::as_str)
    }

    /// The system prompt and tool schemas, roughly counted.
    #[must_use]
    pub fn estimated_prompt_tokens(&self) -> u64 {
        prompt::estimate_tokens(&self.system_prompt) + prompt::estimate_tokens(&self.tool_schemas())
    }

    /// Estimated tokens of each part of the next prompt, for `/context`:
    /// the system prompt's sections, the tool schemas and the messages.
    #[must_use]
    pub fn context_breakdown(&self) -> Vec<(String, u64)> {
        let mut parts: Vec<(String, u64)> = prompt::sections(&self.system_prompt)
            .into_iter()
            .map(|(name, text)| (name.to_string(), prompt::estimate_tokens(&text)))
            .collect();
        parts.push((
            "Tool schemas".to_string(),
            prompt::estimate_tokens(&self.tool_schemas()),
        ));
        let mut messages = String::new();
        for message in &self.messages {
            messages.push_str(&message.text());
            for call in &message.tool_calls {
                messages.push_str(&call.name);
                messages.push_str(&call.arguments);
            }
        }
        parts.push(("Messages".to_string(), prompt::estimate_tokens(&messages)));
        parts
    }

    fn tool_schemas(&self) -> String {
        let mut text = String::new();
        for tool in &self.tools {
            text.push_str(tool.description());
            text.push_str(&tool.parameters().to_string());
        }
        text
    }

    async fn ask_model(&mut self, events: &Events) -> Result<Message> {
        self.read_inbox(events)?;
        let mut conversation = vec![Message::system(&self.system_prompt)];
        conversation.extend(self.messages.iter().cloned());
        let options = self
            .config
            .model_options(self.client.provider().id, &self.model);
        let request = ChatRequest {
            model: &self.model,
            messages: &conversation,
            tools: &self.tools,
            options: &options,
            routing: &self.config.openrouter,
            sticky_provider: self.routed_provider(),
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
        self.count_answer(&answer, &options, events)?;
        Ok(answer.message)
    }

    /// Shows and counts an answer's tokens and cost, and remembers its route.
    fn count_answer(
        &mut self,
        answer: &Answer,
        options: &ModelOptions,
        events: &Events,
    ) -> Result<()> {
        events.send(Event::Usage(answer.usage)).ok();
        if let Some(error) = &answer.price_error {
            events
                .send(Event::Notice(format!(
                    "This answer's cost is not counted: {error}"
                )))
                .ok();
        }
        self.remember_route(answer.provider.clone(), options);
        self.last_prompt_tokens = answer.usage.prompt_tokens;
        let model = self.model.clone();
        self.add_usage(&model, answer.usage)
    }

    /// Adds the messages from other sessions to the conversation. They are
    /// text the user did not write, so sending data away asks from now on.
    fn read_inbox(&mut self, events: &Events) -> Result<()> {
        let messages =
            std::mem::take(&mut *self.inbox.lock().unwrap_or_else(PoisonError::into_inner));
        for PeerMessage { from, text } in messages {
            self.grants.mark_outside_content();
            self.record(Message::user(format!(
                "(A message from the Prodip session \"{from}\", not from the user: {text})"
            )))?;
            events.send(Event::PeerMessage { from, text }).ok();
        }
        Ok(())
    }

    /// Sticks to the upstream provider of the model's first answer. Chosen
    /// providers already pin the route; only `OpenRouter` and `AnonRouter`
    /// route.
    fn remember_route(&mut self, provider: Option<String>, options: &ModelOptions) {
        let Some(provider) = provider else { return };
        let routes = self.client.is_openrouter()
            || self.client.provider().id == crate::providers::ANONROUTER;
        if options.providers.is_empty() && routes {
            self.routed_providers
                .entry(self.model.clone())
                .or_insert(provider);
        }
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
        // Shown first: a checkpoint of a large project takes a while.
        events.send(Event::ToolStarted(call.clone())).ok();
        self.checkpoint_before(&request, events).await;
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
            Decision::Allow if self.needs_review(request, &permissions) => {
                self.review(call, request, events).await
            }
            Decision::Allow => Gate::Run,
            Decision::Deny(reason) => Gate::Refuse(ToolOutput::error(format!("Denied: {reason}"))),
            Decision::Ask => self.ask_user(call, request, events).await,
        }
    }

    fn needs_review(&self, request: &Request, permissions: &PermissionsConfig) -> bool {
        permissions.reviewer.is_some()
            && permissions::is_unclassified(
                request,
                permissions,
                &self.grants,
                &self.context.project_dir,
            )
    }

    /// Runs the command when the reviewer calls it safe; asks the user when
    /// it is risky or the reviewer failed, never running it unreviewed.
    async fn review(&mut self, call: &ToolCall, request: &Request, events: &Events) -> Gate {
        let model = self.config.permissions.reviewer.clone().unwrap_or_default();
        let result = match self.openrouter_client() {
            Ok(client) => {
                reviewer::review(&client, &model, &request.subject, &self.context.project_dir).await
            }
            Err(error) => Err(error),
        };
        let notice = match result {
            Ok(review) => {
                if let Err(error) = self.add_usage(&model, review.usage) {
                    events.send(Event::Notice(error.to_string())).ok();
                }
                if review.verdict == Verdict::Safe {
                    return Gate::Run;
                }
                format!("The reviewer {model} finds this command risky.")
            }
            Err(error) => format!("The reviewer {model} failed, so this command asks: {error}"),
        };
        events.send(Event::Notice(notice)).ok();
        self.ask_user(call, request, events).await
    }

    /// The conversation's client when it is `OpenRouter`'s, else a new one.
    fn openrouter_client(&self) -> Result<Client> {
        if self.client.is_openrouter() {
            return Ok(self.client.clone());
        }
        Client::for_provider(crate::providers::OPENROUTER, &self.config)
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

/// The first user message and the latest answer, cut short, for the title.
fn first_exchange(messages: &[Message]) -> String {
    let question = messages
        .iter()
        .find(|message| message.role == Role::User)
        .map(Message::text)
        .unwrap_or_default();
    let answer = messages.last().map(Message::text).unwrap_or_default();
    format!(
        "User: {}\nAssistant: {}",
        compact::cut(&question, 2_000),
        compact::cut(&answer, 2_000)
    )
}

fn with_date(mut message: Message) -> Message {
    if message.role != Role::User {
        return message;
    }
    message.parts.insert(
        0,
        Part::Text {
            text: format!(
                "{} {} ",
                prompt::date_line(SystemTime::now()),
                prompt::LANGUAGE_NOTE
            ),
        },
    );
    message
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::checkpoints::Checkpoints;
    use crate::config::SandboxConfig;
    use crate::edit_history::EditHistory;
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
                events: None,
            },
            system_prompt: "test".into(),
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

    #[tokio::test]
    async fn the_first_answer_names_the_session_and_usage_is_counted_per_model() {
        let project = temp_project("title");
        let url = serve_sequence(vec![text_stream("Hi."), text_stream("A greeting")]).await;
        let mut agent = agent_for(&url, &project);
        let session = Session::create(&project.join("sessions"), &project, "m/x").unwrap();
        agent.session = Some(session);
        let (sender, mut receiver) = mpsc::unbounded_channel();
        agent.send(Message::user("hello"), &sender).await.unwrap();
        drop(sender);
        let mut titles = Vec::new();
        while let Some(event) = receiver.recv().await {
            titles.extend(match event {
                Event::Title(text) => Some(text),
                _ => None,
            });
        }
        assert_eq!(titles, ["A greeting"]);
        assert!(agent.session.as_ref().unwrap().has_title());
        let models: Vec<&String> = agent.usage_by_model.keys().collect();
        assert_eq!(models, ["m/x", crate::config::DEFAULT_MODEL]);
        std::fs::remove_dir_all(&project).unwrap();
    }

    /// Denies every permission request and returns the notices, with
    /// `started <tool>` for each tool call and `checkpoint <label>` for each
    /// checkpoint.
    async fn deny_and_collect_notices(mut receiver: mpsc::UnboundedReceiver<Event>) -> Vec<String> {
        let mut notices = Vec::new();
        while let Some(event) = receiver.recv().await {
            match event {
                Event::PermissionNeeded { reply, .. } => reply.send(Approval::Deny).unwrap(),
                Event::Notice(text) => notices.push(text),
                Event::ToolStarted(call) => notices.push(format!("started {}", call.name)),
                Event::Checkpoint { label, .. } => notices.push(format!("checkpoint {label}")),
                _ => {}
            }
        }
        notices
    }

    /// Runs `touch made` in auto mode with a reviewer whose probability of
    /// "safe" is `safe`, denying any question; returns the notices and
    /// whether the command ran.
    async fn reviewed_touch(name: &str, safe: f64) -> (Vec<String>, bool) {
        let project = temp_project(name);
        let decision = json!({ "answers": { "safe": { "type": "noul", "noul": safe } } });
        let (url, _seen) = crate::test_server::start(vec![
            crate::test_server::Route::new(
                "POST /v1/chat/completions",
                200,
                tool_call_stream("call_1", "bash", "{\"command\":\"touch made\"}"),
            ),
            crate::test_server::Route::new("POST /alpha/decisions", 200, decision.to_string()),
        ])
        .await;
        let mut agent = agent_for(&format!("{url}/v1"), &project);
        let mut config = Config::default();
        config.permissions.reviewer = Some("typesafe/jev-1.14".into());
        config.limits.max_steps = 1;
        agent.config = Arc::new(config);
        agent.mode = Mode::Auto;
        let (sender, receiver) = mpsc::unbounded_channel();
        let notices = tokio::spawn(deny_and_collect_notices(receiver));
        agent.send(Message::user("make it"), &sender).await.unwrap();
        drop(sender);
        let ran = project.join("made").exists();
        std::fs::remove_dir_all(&project).unwrap();
        (notices.await.unwrap(), ran)
    }

    #[tokio::test]
    async fn the_reviewer_lets_safe_commands_run_and_risky_ones_ask() {
        let (_, ran) = reviewed_touch("review-safe", 0.95).await;
        assert!(ran);
        let (notices, ran) = reviewed_touch("review-risky", 0.1).await;
        assert!(!ran);
        assert!(
            notices.iter().any(|notice| notice.contains("risky")),
            "{notices:?}"
        );
    }

    /// The request bodies of two messages to a server whose answers come
    /// from `DeepInfra`, with `config`.
    async fn two_turn_bodies(config: Config) -> (Vec<String>, Option<String>) {
        let fragment =
            json!({ "provider": "DeepInfra", "choices": [{ "delta": { "content": "ok" } }] });
        let stream = format!("data: {fragment}\n\ndata: [DONE]\n\n");
        let (url, seen) = crate::test_server::start(vec![crate::test_server::Route::new(
            "POST /chat/completions",
            200,
            stream,
        )])
        .await;
        let mut agent = agent_for(&url, Path::new("/tmp"));
        agent.config = Arc::new(config);
        let (sender, _receiver) = mpsc::unbounded_channel();
        agent.send(Message::user("one"), &sender).await.unwrap();
        agent.send(Message::user("two"), &sender).await.unwrap();
        let bodies = seen.lock().unwrap().clone();
        (bodies, agent.routed_provider().map(String::from))
    }

    #[tokio::test]
    async fn the_first_upstream_provider_is_asked_for_again() {
        let (bodies, routed) = two_turn_bodies(Config::default()).await;
        assert!(!bodies[0].contains("\"order\""));
        assert!(bodies[1].contains(r#""provider":{"allow_fallbacks":true,"order":["DeepInfra"]}"#));
        assert_eq!(routed.as_deref(), Some("DeepInfra"));
        let mut chosen = Config::default();
        chosen.models.insert(
            "m/x".into(),
            ModelOptions {
                providers: vec!["groq".into()],
                ..ModelOptions::default()
            },
        );
        let (bodies, routed) = two_turn_bodies(chosen).await;
        assert!(bodies[1].contains(r#""order":["groq"]"#));
        assert_eq!(routed, None);
    }

    #[tokio::test]
    async fn compaction_in_the_middle_of_a_turn_keeps_the_request() {
        let project = temp_project("compact");
        let big_prompt = json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "c1", "function": { "name": "nothing", "arguments": "{}" } }] } }], "usage": { "prompt_tokens": 900 } });
        let (url, seen) = crate::test_server::serve_sequence_seen(vec![
            format!("data: {big_prompt}\n\ndata: [DONE]\n\n"),
            text_stream("SUMMARY OF THE WORK"),
            text_stream("Fixed."),
        ])
        .await;
        let mut agent = agent_for(&url, &project);
        let mut config = Config::default();
        config.compact.context_window = Some(1_000);
        agent.config = Arc::new(config);
        agent.session = Some(Session::create(&project.join("sessions"), &project, "m/x").unwrap());
        let (sender, _receiver) = mpsc::unbounded_channel();
        agent
            .send(Message::user("fix the parser bug"), &sender)
            .await
            .unwrap();
        let last_body = seen.lock().unwrap()[2].clone();
        let summary_at = last_body.find("SUMMARY OF THE WORK").unwrap();
        let request_at = last_body.rfind("fix the parser bug").unwrap();
        assert!(summary_at < request_at, "{last_body}");
        assert!(last_body.contains("compacted while you were working on this request"));
        assert_eq!(agent.messages.len(), 3);
        let path = agent.session.as_ref().unwrap().path().to_path_buf();
        let (_, entries) = Session::open(&path).unwrap();
        assert_eq!(crate::session::messages_on_branch(&entries), agent.messages);
        std::fs::remove_dir_all(&project).unwrap();
    }

    #[tokio::test]
    async fn compaction_stops_when_the_summary_alone_fills_the_threshold() {
        let project = temp_project("compact-floor");
        let big_prompt = json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "c1", "function": { "name": "nothing", "arguments": "{}" } }] } }], "usage": { "prompt_tokens": 900 } });
        let big_prompt = format!("data: {big_prompt}\n\ndata: [DONE]\n\n");
        let url = serve_sequence(vec![
            big_prompt.clone(),
            text_stream("SUMMARY"),
            big_prompt,
            text_stream("Done."),
        ])
        .await;
        let mut agent = agent_for(&url, &project);
        let mut config = Config::default();
        config.compact.context_window = Some(1_000);
        agent.config = Arc::new(config);
        let (sender, receiver) = mpsc::unbounded_channel();
        let notices = tokio::spawn(deny_and_collect_notices(receiver));
        let outcome = agent.send(Message::user("go"), &sender).await.unwrap();
        drop(sender);
        assert_eq!(outcome, Outcome::Answered);
        assert_eq!(agent.compaction, Compaction::Off);
        let notices = notices.await.unwrap();
        assert!(
            notices
                .iter()
                .any(|notice| notice.starts_with("Automatic compaction is off")),
            "{notices:?}"
        );
        std::fs::remove_dir_all(&project).unwrap();
    }

    #[tokio::test]
    async fn a_turn_takes_one_checkpoint_and_commits_its_files() {
        let project = temp_project("autocommit");
        crate::git::init_test_repository(&project).await;
        let url = serve_sequence(vec![
            tool_call_stream("c1", "bash", "{\"command\":\"echo x > made.txt\"}"),
            tool_call_stream("c2", "bash", "{\"command\":\"echo y >> made.txt\"}"),
            text_stream("Done."),
            text_stream("feat: add made.txt"),
        ])
        .await;
        let mut agent = agent_for(&url, &project);
        let mut config = Config::default();
        config.git.auto_commit = true;
        agent.config = Arc::new(config);
        agent.mode = Mode::Auto;
        let store = std::env::temp_dir().join(format!("prodip-agent-store-{}", std::process::id()));
        agent.undo = Undo::Project(Checkpoints::at(store.clone(), &project));
        let (sender, receiver) = mpsc::unbounded_channel();
        let notices = tokio::spawn(deny_and_collect_notices(receiver));
        agent.send(Message::user("make it"), &sender).await.unwrap();
        drop(sender);
        let notices = notices.await.unwrap();
        let checkpoints = notices
            .iter()
            .filter(|notice| notice.starts_with("checkpoint"))
            .count();
        assert_eq!(checkpoints, 1);
        assert_eq!(notices[0], "started bash", "shown before the checkpoint");
        assert!(
            notices
                .iter()
                .any(|notice| notice.contains("feat: add made.txt")),
            "{notices:?}"
        );
        let log = crate::git::run(&project, &[], &["log", "--format=%s"])
            .await
            .unwrap();
        assert_eq!(log.trim(), "feat: add made.txt");
        std::fs::remove_dir_all(&project).unwrap();
        std::fs::remove_dir_all(&store).unwrap();
    }

    #[tokio::test]
    async fn an_edit_history_undoes_every_file_a_turn_wrote() {
        let project = temp_project("edit-history");
        std::fs::write(project.join("a.txt"), "old").unwrap();
        let url = serve_sequence(vec![
            tool_call_stream("c1", "write", "{\"path\":\"a.txt\",\"content\":\"new\"}"),
            tool_call_stream("c2", "write", "{\"path\":\"b.txt\",\"content\":\"new\"}"),
            text_stream("Done."),
        ])
        .await;
        let mut agent = agent_for(&url, &project);
        agent.mode = Mode::Auto;
        agent.undo = Undo::Edits(EditHistory::at(project.join("store")));
        let (sender, _receiver) = mpsc::unbounded_channel();
        agent.send(Message::user("write"), &sender).await.unwrap();
        assert!(project.join("b.txt").exists());
        assert_eq!(agent.undo.list().await.unwrap().len(), 1);
        agent.undo.undo().await.unwrap();
        let restored = std::fs::read_to_string(project.join("a.txt")).unwrap();
        assert_eq!(restored, "old");
        assert!(!project.join("b.txt").exists());
        std::fs::remove_dir_all(&project).unwrap();
    }

    #[tokio::test]
    async fn a_user_command_joins_the_conversation_without_a_model_call() {
        let project = temp_project("user-command");
        let mut agent = agent_for("http://127.0.0.1:9", &project);
        let (sender, _receiver) = mpsc::unbounded_channel();
        agent.run_user_command("echo hi", &sender).await.unwrap();
        assert_eq!(agent.messages.len(), 1);
        assert_eq!(
            agent.messages[0].text(),
            "I ran this command myself:\n$ echo hi\nhi\n"
        );
        std::fs::remove_dir_all(&project).unwrap();
    }

    #[tokio::test]
    async fn messages_from_other_sessions_enter_before_the_next_call() {
        let project = temp_project("inbox");
        let (url, seen) =
            crate::test_server::serve_sequence_seen(vec![text_stream("Noted.")]).await;
        let mut agent = agent_for(&url, &project);
        agent.inbox.lock().unwrap().push(PeerMessage {
            from: "Docs".into(),
            text: "the API changed".into(),
        });
        let (sender, mut receiver) = mpsc::unbounded_channel();
        agent.send(Message::user("go on"), &sender).await.unwrap();
        assert!(seen.lock().unwrap()[0].contains("not from the user: the API changed"));
        assert!(agent.inbox.lock().unwrap().is_empty());
        drop(sender);
        let mut heard = Vec::new();
        while let Some(event) = receiver.recv().await {
            heard.extend(match event {
                Event::PeerMessage { from, .. } => Some(from),
                _ => None,
            });
        }
        assert_eq!(heard, ["Docs"]);
        std::fs::remove_dir_all(&project).unwrap();
    }

    #[test]
    fn the_context_breakdown_names_each_part() {
        let mut agent = agent_for("http://unused", Path::new("/tmp"));
        agent.messages.push(Message::user("x".repeat(400)));
        let breakdown = agent.context_breakdown();
        let names: Vec<&str> = breakdown.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["System prompt", "Tool schemas", "Messages"]);
        assert_eq!(breakdown[2].1, 100);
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
