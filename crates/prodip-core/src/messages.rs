//! One streamed answer through Anthropic's Messages API, which the Claude
//! plan's sign-in tokens require and the API-key Anthropic provider does not
//! use. The conversation goes out as user and assistant turns of content
//! blocks; tool calls arrive as `tool_use` blocks and their results go back
//! as `tool_result` blocks. Claude's plan tokens accept a request only with
//! the Claude Code identity in the system prompt and Claude Code's beta
//! headers, as pi and Jonaki send them.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::chat::{Answer, ChatRequest, Delta};
use crate::client::Client;
use crate::message::{Message, Part, Role, ToolCall, Usage};
use crate::sse::SseLines;
use crate::tool::Tool;
use crate::{Context, Error, Result};

pub(crate) const ANTHROPIC_VERSION: &str = "2023-06-01";
pub(crate) const CLAUDE_CODE_BETA: &str = "claude-code-20250219,oauth-2025-04-20";
pub(crate) const MODEL_LIST_BETA: &str = "oauth-2025-04-20";
pub(crate) const CLAUDE_CODE_USER_AGENT: &str = "claude-cli/2.1.322";

/// Anthropic accepts a Claude plan token only when the prompt carries this
/// identity; pi and Jonaki send it as the first system block.
const CLAUDE_CODE_IDENTITY: &str = "You are Claude Code, Anthropic's official CLI for Claude.";

/// Anthropic requires `max_tokens`; a request of Prodip's own leaves it unset.
const FALLBACK_MAX_TOKENS: u64 = 8192;

/// Claude Code's tool names, mapped case-insensitively as in pi. Names that
/// are not on the list, such as `web_fetch`, pass unchanged.
const CLAUDE_CODE_TOOLS: [&str; 17] = [
    "Read",
    "Write",
    "Edit",
    "Bash",
    "Grep",
    "Glob",
    "AskUserQuestion",
    "EnterPlanMode",
    "ExitPlanMode",
    "KillShell",
    "NotebookEdit",
    "Skill",
    "Task",
    "TaskOutput",
    "TodoWrite",
    "WebFetch",
    "WebSearch",
];

/// Streams one answer, calling `on_delta` for each piece of text or reasoning.
pub(crate) async fn chat(
    client: &Client,
    request: &ChatRequest<'_>,
    mut on_delta: impl FnMut(Delta) + Send,
) -> Result<Answer> {
    let mut response = client.post("/messages", &request_body(request)).await?;
    let mut lines = SseLines::default();
    let mut answer = AnswerBuilder::new(request.tools);
    while !answer.finished {
        let Some(chunk) = response
            .chunk()
            .await
            .context("reading the model's answer")?
        else {
            break;
        };
        answer.add_payloads(&lines.push(&chunk), &mut on_delta)?;
    }
    answer.finish()
}

/// The JSON body of a Messages request.
#[must_use]
pub fn request_body(request: &ChatRequest<'_>) -> Value {
    let mut body = json!({
        "model": request.model,
        "max_tokens": max_tokens_for(request.model),
        "stream": true,
        "system": system_blocks(request.messages),
        "messages": conversation(request.messages),
    });
    if !request.tools.is_empty() {
        body["tools"] = tools_json(request.tools);
    }
    body
}

/// The output limit for a model, from pi's catalog of the Claude models
/// (pi-ai 1.10.0, as Jonaki D-203 uses it).
fn max_tokens_for(model: &str) -> u64 {
    if !model.starts_with("claude-") {
        return FALLBACK_MAX_TOKENS;
    }
    if model.contains("claude-opus-4-1") {
        return 32_000;
    }
    if model.contains("-4-5") {
        return 64_000;
    }
    if model.contains("-3-") {
        return 8192;
    }
    128_000
}

fn cached_block(text: &str) -> Value {
    json!({
        "type": "text",
        "text": text,
        "cache_control": { "type": "ephemeral" },
    })
}

fn system_blocks(messages: &[Message]) -> Value {
    let mut blocks = vec![cached_block(CLAUDE_CODE_IDENTITY)];
    for message in messages
        .iter()
        .filter(|message| message.role == Role::System)
    {
        let text = message.text();
        if !text.trim().is_empty() {
            blocks.push(cached_block(&text));
        }
    }
    Value::Array(blocks)
}

fn conversation(messages: &[Message]) -> Value {
    let mut turns: Vec<(&'static str, Vec<Value>)> = Vec::new();
    for message in messages {
        match message.role {
            Role::System => {}
            Role::User => push_turn(&mut turns, "user", user_blocks(&message.parts)),
            Role::Assistant => push_turn(&mut turns, "assistant", assistant_blocks(message)),
            Role::Tool => push_turn(&mut turns, "user", vec![tool_result_block(message)]),
        }
    }
    cache_last_turn(&mut turns);
    Value::Array(
        turns
            .into_iter()
            .map(|(role, blocks)| json!({ "role": role, "content": blocks }))
            .collect(),
    )
}

fn push_turn(turns: &mut Vec<(&'static str, Vec<Value>)>, role: &'static str, blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    if let Some((last_role, last_blocks)) = turns.last_mut()
        && *last_role == role
    {
        last_blocks.extend(blocks);
        return;
    }
    turns.push((role, blocks));
}

fn cache_last_turn(turns: &mut [(&'static str, Vec<Value>)]) {
    let Some((_, blocks)) = turns.iter_mut().rev().find(|(role, _)| *role == "user") else {
        return;
    };
    let Some(block) = blocks.last_mut() else {
        return;
    };
    let cacheable = matches!(
        block["type"].as_str(),
        Some("text" | "image" | "tool_result")
    );
    if cacheable {
        block["cache_control"] = json!({ "type": "ephemeral" });
    }
}

fn user_blocks(parts: &[Part]) -> Vec<Value> {
    let mut blocks = Vec::new();
    let has_text = parts
        .iter()
        .any(|part| matches!(part, Part::Text { text } if !text.trim().is_empty()));
    let has_image = parts.iter().any(|part| matches!(part, Part::Image { .. }));
    if has_image && !has_text {
        blocks.push(json!({ "type": "text", "text": "(see attached image)" }));
    }
    for part in parts {
        match part {
            Part::Text { text } if !text.trim().is_empty() => {
                blocks.push(json!({ "type": "text", "text": text }));
            }
            Part::Text { .. } => {}
            Part::Image { media_type, data } => blocks.push(json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": media_type,
                    "data": data,
                },
            })),
        }
    }
    blocks
}

fn assistant_blocks(message: &Message) -> Vec<Value> {
    let mut blocks = Vec::new();
    let text = message.text();
    if !text.trim().is_empty() {
        blocks.push(json!({ "type": "text", "text": text }));
    }
    for call in &message.tool_calls {
        blocks.push(json!({
            "type": "tool_use",
            "id": normalized_tool_call_id(&call.id),
            "name": claude_code_name(&call.name),
            "input": arguments_object(&call.arguments),
        }));
    }
    blocks
}

fn tool_result_block(message: &Message) -> Value {
    json!({
        "type": "tool_result",
        "tool_use_id": normalized_tool_call_id(message.tool_call_id.as_deref().unwrap_or("")),
        "content": message.text(),
    })
}

fn arguments_object(arguments: &str) -> Value {
    serde_json::from_str(arguments).unwrap_or_else(|_| json!({}))
}

/// Anthropic requires tool ids to use only letters, digits, underscore and
/// hyphen, up to 64 characters.
fn normalized_tool_call_id(id: &str) -> String {
    id.chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' || character == '-' {
                character
            } else {
                '_'
            }
        })
        .take(64)
        .collect()
}

/// Claude Code's canonical casing for a tool it also has; other names pass
/// unchanged.
fn claude_code_name(name: &str) -> String {
    let lowercase = name.to_ascii_lowercase();
    CLAUDE_CODE_TOOLS
        .iter()
        .find(|tool| tool.eq_ignore_ascii_case(&lowercase))
        .map_or_else(|| name.to_string(), |tool| (*tool).to_string())
}

/// The app's own spelling of a tool name Claude answered with.
fn original_tool_name(name: &str, tools: &[String]) -> String {
    tools
        .iter()
        .find(|tool| {
            tool.eq_ignore_ascii_case(name) || claude_code_name(tool).eq_ignore_ascii_case(name)
        })
        .cloned()
        .unwrap_or_else(|| name.to_string())
}

fn tools_json(tools: &[std::sync::Arc<dyn Tool>]) -> Value {
    let mut definitions: Vec<Value> = tools.iter().map(|tool| tool_json(tool.as_ref())).collect();
    if let Some(last) = definitions.last_mut() {
        last["cache_control"] = json!({ "type": "ephemeral" });
    }
    Value::Array(definitions)
}

fn tool_json(tool: &dyn Tool) -> Value {
    let parameters = tool.parameters();
    let mut schema = Map::new();
    schema.insert("type".to_string(), json!("object"));
    schema.insert(
        "properties".to_string(),
        parameters
            .get("properties")
            .cloned()
            .unwrap_or_else(|| json!({})),
    );
    schema.insert(
        "required".to_string(),
        parameters
            .get("required")
            .cloned()
            .unwrap_or_else(|| json!([])),
    );
    for key in ["additionalProperties", "$defs", "definitions"] {
        if let Some(value) = parameters.get(key) {
            schema.insert(key.to_string(), value.clone());
        }
    }
    json!({
        "name": claude_code_name(tool.name()),
        "description": tool.description(),
        "input_schema": Value::Object(schema),
    })
}

enum BlockKind {
    Text,
    Thinking,
    ToolUse,
    Other,
}

struct OpenBlock {
    kind: BlockKind,
    id: String,
    name: String,
    initial_input: Option<Value>,
    partial_json: String,
}

impl OpenBlock {
    fn new(kind: BlockKind) -> Self {
        Self {
            kind,
            id: String::new(),
            name: String::new(),
            initial_input: None,
            partial_json: String::new(),
        }
    }
}

fn tool_block(block: &Value) -> OpenBlock {
    OpenBlock {
        kind: BlockKind::ToolUse,
        id: block["id"].as_str().unwrap_or_default().to_string(),
        name: block["name"].as_str().unwrap_or_default().to_string(),
        initial_input: block.get("input").cloned(),
        partial_json: String::new(),
    }
}

fn block_index(event: &Value) -> Option<usize> {
    event["index"]
        .as_u64()
        .and_then(|value| usize::try_from(value).ok())
}

struct AnswerBuilder {
    text: String,
    blocks: BTreeMap<usize, OpenBlock>,
    tool_calls: Vec<(usize, ToolCall)>,
    tool_names: Vec<String>,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_creation_tokens: u64,
    reasoning_tokens: u64,
    stop_reason: Option<String>,
    finished: bool,
}

impl AnswerBuilder {
    fn new(tools: &[std::sync::Arc<dyn Tool>]) -> Self {
        Self {
            text: String::new(),
            blocks: BTreeMap::new(),
            tool_calls: Vec::new(),
            tool_names: tools.iter().map(|tool| tool.name().to_string()).collect(),
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_creation_tokens: 0,
            reasoning_tokens: 0,
            stop_reason: None,
            finished: false,
        }
    }

    fn add_payloads(
        &mut self,
        payloads: &[String],
        on_delta: &mut impl FnMut(Delta),
    ) -> Result<()> {
        for payload in payloads {
            if self.finished {
                break;
            }
            let event: Value = serde_json::from_str(payload)
                .context(format!("parsing a stream event: {payload}"))?;
            if let Some(delta) = self.add(&event)? {
                on_delta(delta);
            }
        }
        Ok(())
    }

    fn add(&mut self, event: &Value) -> Result<Option<Delta>> {
        match event["type"].as_str().unwrap_or_default() {
            "message_start" => self.apply_usage(&event["message"]["usage"]),
            "content_block_start" => return Ok(self.start_block(event)),
            "content_block_delta" => return Ok(self.delta_event(event)),
            "content_block_stop" => self.stop_block(event),
            "message_delta" => self.message_delta(event),
            "message_stop" => self.message_stop()?,
            "error" => return Err(error_event(event)),
            _ => {}
        }
        Ok(None)
    }

    fn apply_usage(&mut self, usage: &Value) {
        let read = |name: &str| usage.get(name).and_then(Value::as_u64);
        if let Some(value) = read("input_tokens") {
            self.input_tokens = value;
        }
        if let Some(value) = read("output_tokens") {
            self.output_tokens = value;
        }
        if let Some(value) = read("cache_read_input_tokens") {
            self.cache_read_tokens = value;
        }
        if let Some(value) = read("cache_creation_input_tokens") {
            self.cache_creation_tokens = value;
        }
        if let Some(value) = usage
            .pointer("/output_tokens_details/thinking_tokens")
            .and_then(Value::as_u64)
        {
            self.reasoning_tokens = value;
        }
    }

    fn start_block(&mut self, event: &Value) -> Option<Delta> {
        let index = block_index(event)?;
        let block = &event["content_block"];
        match block["type"].as_str().unwrap_or_default() {
            "text" => self.start_text_block(index, block),
            "thinking" => {
                self.blocks
                    .insert(index, OpenBlock::new(BlockKind::Thinking));
                None
            }
            "redacted_thinking" => {
                self.blocks.insert(index, OpenBlock::new(BlockKind::Other));
                Some(Delta::Reasoning("[Reasoning redacted]".to_string()))
            }
            "tool_use" => {
                self.blocks.insert(index, tool_block(block));
                None
            }
            _ => {
                self.blocks.insert(index, OpenBlock::new(BlockKind::Other));
                None
            }
        }
    }

    fn start_text_block(&mut self, index: usize, block: &Value) -> Option<Delta> {
        self.blocks.insert(index, OpenBlock::new(BlockKind::Text));
        let text = block["text"].as_str().filter(|text| !text.is_empty())?;
        self.text.push_str(text);
        Some(Delta::Text(text.to_string()))
    }

    fn delta_event(&mut self, event: &Value) -> Option<Delta> {
        let index = block_index(event)?;
        let block = self.blocks.get_mut(&index)?;
        let delta = &event["delta"];
        match (delta["type"].as_str(), &block.kind) {
            (Some("text_delta"), BlockKind::Text) => {
                let text = delta["text"].as_str().filter(|text| !text.is_empty())?;
                self.text.push_str(text);
                Some(Delta::Text(text.to_string()))
            }
            (Some("thinking_delta"), BlockKind::Thinking) => {
                let thinking = delta["thinking"].as_str().filter(|text| !text.is_empty())?;
                Some(Delta::Reasoning(thinking.to_string()))
            }
            (Some("input_json_delta"), BlockKind::ToolUse) => {
                if let Some(piece) = delta["partial_json"].as_str() {
                    block.partial_json.push_str(piece);
                }
                None
            }
            _ => None,
        }
    }

    fn stop_block(&mut self, event: &Value) {
        let Some(index) = block_index(event) else {
            return;
        };
        let Some(block) = self.blocks.remove(&index) else {
            return;
        };
        if !matches!(block.kind, BlockKind::ToolUse) {
            return;
        }
        let arguments = if !block.partial_json.is_empty() {
            block.partial_json
        } else if let Some(input) = block
            .initial_input
            .filter(|input| input.as_object().is_some_and(|object| !object.is_empty()))
        {
            input.to_string()
        } else {
            "{}".to_string()
        };
        self.tool_calls.push((
            index,
            ToolCall {
                id: block.id,
                name: original_tool_name(&block.name, &self.tool_names),
                arguments,
            },
        ));
    }

    fn message_delta(&mut self, event: &Value) {
        if let Some(reason) = event["delta"]["stop_reason"]
            .as_str()
            .filter(|reason| !reason.is_empty())
        {
            self.stop_reason = Some(reason.to_string());
        }
        self.apply_usage(&event["usage"]);
    }

    fn message_stop(&mut self) -> Result<()> {
        self.finished = true;
        match self.stop_reason.as_deref() {
            Some("refusal" | "sensitive") => {
                Err(Error::new("Claude refused to complete the request"))
            }
            Some("max_tokens" | "model_context_window_exceeded") => Err(Error::new(
                "the reply reached the model's output limit and was cut off",
            )),
            _ => Ok(()),
        }
    }

    fn finish(mut self) -> Result<Answer> {
        if !self.finished {
            return Err(Error::new(
                "the reply from Claude ended before it was complete",
            ));
        }
        self.tool_calls.sort_by_key(|(index, _)| *index);
        let tool_calls = self.tool_calls.into_iter().map(|(_, call)| call).collect();
        let usage = Usage {
            prompt_tokens: self.input_tokens + self.cache_read_tokens + self.cache_creation_tokens,
            completion_tokens: self.output_tokens,
            cached_tokens: self.cache_read_tokens,
            reasoning_tokens: self.reasoning_tokens,
            cost: 0.0,
        };
        Ok(Answer {
            message: Message::assistant(self.text, tool_calls),
            usage,
            provider: None,
            price_error: None,
        })
    }
}

fn error_event(event: &Value) -> Error {
    let kind = event["error"]["type"].as_str().unwrap_or_default();
    let message = event["error"]["message"].as_str().unwrap_or("no details");
    if matches!(kind, "authentication_error" | "permission_error") {
        return Error::new(format!(
            "Claude no longer accepts this sign-in: {message}; run /login again"
        ));
    }
    Error::new(format!("Claude failed: {message}"))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::config::{ModelOptions, OpenRouterConfig};
    use crate::providers::{self, CLAUDE};
    use crate::test_server::serve_once;

    const STREAM: &str = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":100,\"cache_read_input_tokens\":80,\"output_tokens\":0}}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"thinking\"}}\n\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Let me \"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"look.\"}}\n\n",
        "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"call_1\",\"name\":\"Read\",\"input\":{}}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"a.md\\\"}\"}}\n\n",
        "data: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":20}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );

    struct FileTool;

    impl Tool for FileTool {
        fn name(&self) -> &'static str {
            "read"
        }

        fn description(&self) -> &'static str {
            "Read a file."
        }

        fn parameters(&self) -> Value {
            json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"],
            })
        }

        fn request(&self, _arguments: &Value) -> crate::tool::Request {
            crate::tool::Request {
                tool: "Read".to_string(),
                subject: String::new(),
                effect: crate::tool::Effect::ReadOnly,
            }
        }

        fn run<'a>(
            &'a self,
            _arguments: Value,
            _context: &'a crate::tool::ToolContext,
        ) -> crate::tool::BoxFuture<'a, crate::tool::ToolOutput> {
            Box::pin(async { crate::tool::ToolOutput::default() })
        }
    }

    fn request<'a>(
        messages: &'a [Message],
        tools: &'a [Arc<dyn Tool>],
        options: &'a ModelOptions,
        routing: &'a OpenRouterConfig,
    ) -> ChatRequest<'a> {
        ChatRequest {
            model: "claude-sonnet-5",
            messages,
            tools,
            options,
            routing,
            sticky_provider: None,
        }
    }

    #[tokio::test]
    async fn streams_text_reasoning_and_a_tool_call_with_claude_code_headers() {
        let (url, sent) = serve_once("200 OK", "text/event-stream", STREAM).await;
        let claude = providers::find(CLAUDE).unwrap();
        let client = Client::with_provider_key(claude, &url, "token".into());
        let messages = [Message::system("be brief"), Message::user("read a.md")];
        let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(FileTool)];
        let (options, routing) = (ModelOptions::default(), OpenRouterConfig::default());
        let mut deltas = Vec::new();
        let answer = client
            .chat(&request(&messages, &tools, &options, &routing), |delta| {
                deltas.push(delta);
            })
            .await
            .unwrap();
        assert_eq!(deltas[0], Delta::Reasoning("thinking".into()));
        assert_eq!(deltas[1], Delta::Text("Let me ".into()));
        assert_eq!(answer.message.text(), "Let me look.");
        assert_eq!(answer.message.tool_calls[0].id, "call_1");
        assert_eq!(answer.message.tool_calls[0].name, "read");
        assert_eq!(
            answer.message.tool_calls[0].arguments,
            "{\"path\":\"a.md\"}"
        );
        assert_eq!(answer.usage.prompt_tokens, 180);
        assert_eq!(answer.usage.cached_tokens, 80);
        assert_eq!(answer.usage.completion_tokens, 20);
        let sent = sent.await.unwrap();
        assert!(sent.starts_with("POST /messages"));
        assert!(sent.contains("authorization: Bearer token"));
        assert!(sent.contains("anthropic-version: 2023-06-01"));
        assert!(sent.contains("anthropic-beta: claude-code-20250219,oauth-2025-04-20"));
        assert!(sent.contains("user-agent: claude-cli/2.1.322"));
        assert!(sent.contains("x-app: cli"));
        assert!(sent.contains("\"model\":\"claude-sonnet-5\""));
        assert!(sent.contains("\"max_tokens\":128000"));
        assert!(sent.contains(CLAUDE_CODE_IDENTITY));
        assert!(sent.contains("\"name\":\"Read\""));
    }

    #[tokio::test]
    async fn a_stream_without_its_end_is_an_error() {
        let cut = "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hal\"}}\n\n";
        let (url, _sent) = serve_once("200 OK", "text/event-stream", cut).await;
        let client = Client::with_provider_key(providers::find(CLAUDE).unwrap(), &url, "t".into());
        let (options, routing) = (ModelOptions::default(), OpenRouterConfig::default());
        let error = client
            .chat(&request(&[], &[], &options, &routing), |_| {})
            .await
            .unwrap_err();
        assert!(error.to_string().contains("ended before"));
    }

    #[tokio::test]
    async fn an_error_event_names_the_problem() {
        let stream = "data: {\"type\":\"error\",\"error\":{\"type\":\"authentication_error\",\"message\":\"bad token\"}}\n\n";
        let (url, _sent) = serve_once("200 OK", "text/event-stream", stream).await;
        let client = Client::with_provider_key(providers::find(CLAUDE).unwrap(), &url, "t".into());
        let (options, routing) = (ModelOptions::default(), OpenRouterConfig::default());
        let error = client
            .chat(&request(&[], &[], &options, &routing), |_| {})
            .await
            .unwrap_err();
        assert!(error.to_string().contains("run /login again"));
    }

    #[test]
    fn tool_results_share_a_user_turn_and_tool_ids_are_normalized() {
        let call = ToolCall {
            id: "call:1".into(),
            name: "read".into(),
            arguments: "{}".into(),
        };
        let mut result = Message::user("file text");
        result.role = Role::Tool;
        result.tool_call_id = Some("call:1".into());
        let messages = [
            Message::system("be brief"),
            Message::assistant("", vec![call]),
            result,
        ];
        let (options, routing) = (ModelOptions::default(), OpenRouterConfig::default());
        let body = request_body(&request(&messages, &[], &options, &routing));
        assert_eq!(body["system"][0]["text"], CLAUDE_CODE_IDENTITY);
        assert_eq!(body["system"][1]["text"], "be brief");
        assert_eq!(body["messages"][0]["content"][0]["type"], "tool_use");
        assert_eq!(body["messages"][0]["content"][0]["id"], "call_1");
        assert_eq!(body["messages"][1]["content"][0]["type"], "tool_result");
        assert_eq!(body["messages"][1]["content"][0]["tool_use_id"], "call_1");
    }

    #[test]
    fn max_tokens_follows_the_model_catalog() {
        assert_eq!(max_tokens_for("claude-sonnet-5"), 128_000);
        assert_eq!(max_tokens_for("claude-opus-4-5"), 64_000);
        assert_eq!(max_tokens_for("claude-opus-4-1"), 32_000);
        assert_eq!(max_tokens_for("other-model"), 8192);
    }
}
