//! `delegate`: hands a self-contained task to a subagent, a second agent with
//! its own short conversation, and returns its final answer. The subagent's
//! permission prompts and tool steps still reach the screen; its text does
//! not, because only the answer matters to the main conversation.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::agent::{Agent, Event, Events, Outcome};
use crate::client::Client;
use crate::config::Config;
use crate::message::Message;
use crate::permissions::SessionGrants;
use crate::plugins::hooks::Hooks;
use crate::tool::{BoxFuture, Effect, Request, Tool, ToolContext, ToolOutput};

const SUBAGENT_PROMPT: &str = "You are a subagent of Prodip, a coding agent. Do the task you are \
given with the tools, then answer with what the main agent needs: findings, file paths and line \
numbers, or what you changed. Be brief; your answer is all the main agent sees.";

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
            let (sender, receiver) = mpsc::unbounded_channel();
            let mut subagent = self.subagent(kind, context, &sender);
            let forwarding = tokio::spawn(forward_steps(receiver, self.events.clone()));
            let result = subagent.send(Message::user(task), &sender).await;
            drop(sender);
            forwarding.await.ok();
            match result {
                Ok(Outcome::Answered) => ToolOutput::text(last_answer(&subagent.messages)),
                Ok(outcome) => ToolOutput::error(format!("The subagent stopped: {outcome:?}")),
                Err(error) => ToolOutput::error(format!("The subagent failed: {error}")),
            }
        })
    }
}

impl Delegate {
    /// A subagent whose questions go through `events`, and so through
    /// `forward_steps`, when the main agent has a user to ask.
    fn subagent(&self, kind: &str, context: &ToolContext, events: &Events) -> Agent {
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
            context: ToolContext {
                events: context.events.as_ref().map(|_| events.clone()),
                ..context.clone()
            },
            system_prompt: format!(
                "{SUBAGENT_PROMPT}\n\nProject folder: {}",
                context.project_dir.display()
            ),
            messages: Vec::new(),
            session: None,
            context_window: None,
            last_prompt_tokens: 0,
            usage_by_model: BTreeMap::new(),
            routed_providers: BTreeMap::new(),
            checkpoints: None,
            turn_checkpoint: None,
        }
    }
}

/// Passes on what the user must see or answer; drops the subagent's text.
async fn forward_steps(mut receiver: mpsc::UnboundedReceiver<Event>, events: Events) {
    while let Some(event) = receiver.recv().await {
        let keep = matches!(
            event,
            Event::PermissionNeeded { .. }
                | Event::Question { .. }
                | Event::ToolStarted(_)
                | Event::ToolFinished { .. }
                | Event::Usage(_)
                | Event::Notice(_)
        );
        if keep {
            events.send(event).ok();
        }
    }
}

fn last_answer(messages: &[Message]) -> String {
    messages.last().map(Message::text).unwrap_or_default()
}
