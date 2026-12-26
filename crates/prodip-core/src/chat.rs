//! One streamed chat completion in the OpenAI-compatible format that
//! `OpenRouter` and most providers speak; providers on the Responses API
//! are handed to `responses.rs`.
//! Text and reasoning arrive piece by piece and are handed to a callback as
//! they come; tool calls arrive in fragments and are put together here.

use std::sync::Arc;

use serde_json::{Value, json};

use crate::anonrouter;
use crate::client::Client;
use crate::config::{ModelOptions, OpenRouterConfig};
use crate::message::{Message, Part, Role, ToolCall, Usage};
use crate::providers::{ANONROUTER, Api};
use crate::sse::SseLines;
use crate::tool::Tool;
use crate::{Context, Error, Result};

pub struct ChatRequest<'a> {
    pub model: &'a str,
    pub messages: &'a [Message],
    pub tools: &'a [Arc<dyn Tool>],
    pub options: &'a ModelOptions,
    pub routing: &'a OpenRouterConfig,
    /// The upstream provider that served this model earlier in the session,
    /// asked for first so its prompt cache is used (`OpenRouter` only).
    pub sticky_provider: Option<&'a str>,
}

/// A piece of the answer, handed out while the stream runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delta {
    Text(String),
    Reasoning(String),
}

/// The complete answer once the stream has ended.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub message: Message,
    pub usage: Usage,
    /// The upstream provider that served the answer, as `OpenRouter`
    /// names it, such as `"DeepInfra"`, or `AnonRouter`'s id, such as `"munito"`.
    pub provider: Option<String>,
    /// Why the cost of an `AnonRouter` answer is unknown, to tell the user.
    pub price_error: Option<String>,
}

impl Client {
    /// Streams one answer, calling `on_delta` for each piece of text or reasoning.
    ///
    /// # Errors
    /// Fails on a network error, an error status, or an error inside the stream.
    pub async fn chat(
        &self,
        request: &ChatRequest<'_>,
        on_delta: impl FnMut(Delta) + Send,
    ) -> Result<Answer> {
        match self.provider().api {
            Api::Responses => crate::responses::chat(self, request, on_delta).await,
            Api::Messages => crate::messages::chat(self, request, on_delta).await,
            Api::ChatCompletions => self.chat_completions(request, on_delta).await,
        }
    }

    async fn chat_completions(
        &self,
        request: &ChatRequest<'_>,
        mut on_delta: impl FnMut(Delta) + Send,
    ) -> Result<Answer> {
        let mut body = request_body(request);
        if self.is_openrouter() {
            add_openrouter_options(&mut body, request);
        }
        if self.provider().id == ANONROUTER {
            anonrouter::add_options(&mut body, request);
        }
        let mut response = self.post("/chat/completions", &body).await?;
        let selected = response
            .headers()
            .get(anonrouter::SELECTED_MODEL_HEADER)
            .and_then(|value| value.to_str().ok())
            .map(String::from);
        let mut lines = SseLines::default();
        let mut answer = AnswerBuilder::default();
        while let Some(chunk) = response
            .chunk()
            .await
            .context("reading the model's answer")?
        {
            if answer.add_payloads(&lines.push(&chunk), &mut on_delta)? {
                break;
            }
        }
        let mut answer = answer.finish();
        if let Some(selected) = selected {
            price_anonrouter_answer(&mut answer, request.model, &selected).await;
        }
        Ok(answer)
    }
}

/// `AnonRouter` counts tokens but sends no cost, and one model's price
/// differs by provider, so the answer is priced at the provider its
/// header names. A missing price leaves the cost at 0 and says why.
async fn price_anonrouter_answer(answer: &mut Answer, model: &str, selected: &str) {
    let provider = anonrouter::provider_of(selected);
    answer.provider = Some(provider.to_string());
    match anonrouter::cost(&answer.usage, model, provider).await {
        Ok(cost) => answer.usage.cost = cost,
        Err(error) => answer.price_error = Some(error.to_string()),
    }
}

/// The JSON body of a chat request, as every provider takes it. The usage
/// in the last chunk is asked for; `OpenRouter` sends it anyway.
pub fn request_body(request: &ChatRequest<'_>) -> Value {
    let mut body = json!({
        "model": request.model,
        "messages": request.messages.iter().map(message_json).collect::<Vec<_>>(),
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    if !request.tools.is_empty() {
        body["tools"] = request
            .tools
            .iter()
            .map(|tool| tool_json(tool.as_ref()))
            .collect();
    }
    body
}

/// `OpenRouter`'s own options: provider routing, reasoning effort and
/// prompt caching for Claude. Other providers would refuse them.
pub fn add_openrouter_options(body: &mut Value, request: &ChatRequest<'_>) {
    if let Some(provider) = provider_json(request) {
        body["provider"] = provider;
    }
    if let Some(effort) = &request.options.reasoning_effort {
        body["reasoning"] = json!({ "effort": effort });
    }
    // Anthropic models cache only when asked; OpenRouter then places the cache
    // point itself (Jonaki D-175).
    if request.model.starts_with("anthropic/") {
        body["cache_control"] = json!({ "type": "ephemeral" });
    }
}

fn message_json(message: &Message) -> Value {
    match message.role {
        Role::System => json!({ "role": "system", "content": message.text() }),
        Role::User => json!({ "role": "user", "content": user_content(&message.parts) }),
        Role::Tool => json!({
            "role": "tool",
            "tool_call_id": message.tool_call_id,
            "content": message.text(),
        }),
        Role::Assistant => assistant_json(message),
    }
}

/// Plain text stays a string; text with images becomes a list of parts.
fn user_content(parts: &[Part]) -> Value {
    if let [Part::Text { text }] = parts {
        return json!(text);
    }
    let mut content = Vec::new();
    for part in parts {
        match part {
            Part::Text { text } => content.push(json!({ "type": "text", "text": text })),
            Part::Image { media_type, data } => content.push(json!({
                "type": "image_url",
                "image_url": { "url": format!("data:{media_type};base64,{data}") },
            })),
        }
    }
    Value::Array(content)
}

fn assistant_json(message: &Message) -> Value {
    let text = message.text();
    let mut json = json!({
        "role": "assistant",
        "content": if text.is_empty() { Value::Null } else { json!(text) },
    });
    if !message.tool_calls.is_empty() {
        json["tool_calls"] = message
            .tool_calls
            .iter()
            .map(|call| {
                json!({
                    "id": call.id,
                    "type": "function",
                    "function": { "name": call.name, "arguments": call.arguments },
                })
            })
            .collect();
    }
    json
}

fn tool_json(tool: &dyn Tool) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": tool.name(),
            "description": tool.description(),
            "parameters": tool.parameters(),
        },
    })
}

/// Chosen providers replace the routing settings, as in Jonaki D-159. A
/// sticky provider is only tried first: the routing settings still hold
/// and others may answer when it fails.
fn provider_json(request: &ChatRequest<'_>) -> Option<Value> {
    let (options, routing) = (request.options, request.routing);
    if !options.providers.is_empty() {
        return Some(json!({
            "order": options.providers,
            "allow_fallbacks": options.allow_fallbacks,
        }));
    }
    let mut provider = serde_json::Map::new();
    if let Some(sticky) = request.sticky_provider {
        provider.insert("order".into(), json!([sticky]));
        provider.insert("allow_fallbacks".into(), json!(true));
    }
    if let Some(sort) = &routing.sort {
        provider.insert("sort".into(), json!(sort));
    }
    if let Some(data_collection) = &routing.data_collection {
        provider.insert("data_collection".into(), json!(data_collection));
    }
    if let Some(zdr) = routing.zdr {
        provider.insert("zdr".into(), json!(zdr));
    }
    (!provider.is_empty()).then_some(Value::Object(provider))
}

/// Collects stream events into one assistant message.
#[derive(Default)]
struct AnswerBuilder {
    text: String,
    tool_calls: Vec<ToolCall>,
    usage: Usage,
    provider: Option<String>,
}

impl AnswerBuilder {
    /// Takes the payloads of one network chunk; true once `[DONE]` arrived.
    fn add_payloads(
        &mut self,
        payloads: &[String],
        on_delta: &mut impl FnMut(Delta),
    ) -> Result<bool> {
        for payload in payloads {
            if payload == "[DONE]" {
                return Ok(true);
            }
            if let Some(delta) = self.add_payload(payload)? {
                on_delta(delta);
            }
        }
        Ok(false)
    }

    fn add_payload(&mut self, payload: &str) -> Result<Option<Delta>> {
        let event: Value =
            serde_json::from_str(payload).context(format!("parsing a stream event: {payload}"))?;
        self.add(&event)
    }

    /// Takes one stream event; returns the text or reasoning piece in it, if any.
    fn add(&mut self, event: &Value) -> Result<Option<Delta>> {
        if let Some(error) = event.get("error") {
            return Err(Error::new(format!("the model stream failed: {error}")));
        }
        if let Some(usage) = event.get("usage").filter(|usage| !usage.is_null()) {
            self.usage = parse_usage(usage);
        }
        if let Some(provider) = non_empty_str(event, "provider") {
            self.provider = Some(provider.to_string());
        }
        let Some(delta) = event.pointer("/choices/0/delta") else {
            return Ok(None);
        };
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                self.add_tool_call_fragment(call);
            }
        }
        // OpenRouter names it reasoning; DeepSeek and others reasoning_content.
        let reasoning =
            non_empty_str(delta, "reasoning").or_else(|| non_empty_str(delta, "reasoning_content"));
        if let Some(reasoning) = reasoning {
            return Ok(Some(Delta::Reasoning(reasoning.to_string())));
        }
        if let Some(text) = non_empty_str(delta, "content") {
            self.text.push_str(text);
            return Ok(Some(Delta::Text(text.to_string())));
        }
        Ok(None)
    }

    /// The first fragment of a call carries its id and name; later fragments
    /// add pieces of the arguments. `index` says which call a fragment is for.
    fn add_tool_call_fragment(&mut self, fragment: &Value) {
        let index = fragment
            .get("index")
            .and_then(Value::as_u64)
            .and_then(|index| usize::try_from(index).ok())
            .unwrap_or(self.tool_calls.len());
        while self.tool_calls.len() <= index {
            self.tool_calls.push(ToolCall {
                id: String::new(),
                name: String::new(),
                arguments: String::new(),
            });
        }
        let call = &mut self.tool_calls[index];
        if let Some(id) = non_empty_str(fragment, "id") {
            call.id = id.to_string();
        }
        if let Some(name) = fragment.pointer("/function/name").and_then(Value::as_str) {
            call.name.push_str(name);
        }
        if let Some(arguments) = fragment
            .pointer("/function/arguments")
            .and_then(Value::as_str)
        {
            call.arguments.push_str(arguments);
        }
    }

    fn finish(self) -> Answer {
        Answer {
            message: Message::assistant(self.text, self.tool_calls),
            usage: self.usage,
            provider: self.provider,
            price_error: None,
        }
    }
}

fn non_empty_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

pub(crate) fn parse_usage(usage: &Value) -> Usage {
    let count = |pointer: &str| usage.pointer(pointer).and_then(Value::as_u64).unwrap_or(0);
    Usage {
        prompt_tokens: count("/prompt_tokens"),
        completion_tokens: count("/completion_tokens"),
        cached_tokens: count("/prompt_tokens_details/cached_tokens"),
        reasoning_tokens: count("/completion_tokens_details/reasoning_tokens"),
        cost: usage.get("cost").and_then(Value::as_f64).unwrap_or(0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::serve_once;

    const STREAM: &str = concat!(
        ": OPENROUTER PROCESSING\n\n",
        "data: {\"choices\":[{\"delta\":{\"reasoning\":\"thinking\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Let me \"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"look.\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"pa\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"th\\\":\\\"a.md\\\"}\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":20,\"prompt_tokens_details\":{\"cached_tokens\":80},\"cost\":0.0012}}\n\n",
        "data: [DONE]\n\n",
    );

    fn request_with<'a>(
        model: &'a str,
        messages: &'a [Message],
        options: &'a ModelOptions,
        routing: &'a OpenRouterConfig,
    ) -> ChatRequest<'a> {
        ChatRequest {
            model,
            messages,
            tools: &[],
            options,
            routing,
            sticky_provider: None,
        }
    }

    #[tokio::test]
    async fn streams_text_and_assembles_a_tool_call() {
        let (url, request) = serve_once("200 OK", "text/event-stream", STREAM).await;
        let client = Client::with_key(&url, "test-key".into());
        let messages = [Message::user("read a.md")];
        let options = ModelOptions::default();
        let routing = OpenRouterConfig::default();
        let mut deltas = Vec::new();
        let answer = client
            .chat(
                &request_with("m/x", &messages, &options, &routing),
                |delta| deltas.push(delta),
            )
            .await
            .unwrap();
        assert_eq!(deltas[0], Delta::Reasoning("thinking".into()));
        assert_eq!(answer.message.text(), "Let me look.");
        assert_eq!(answer.message.tool_calls[0].id, "call_1");
        assert_eq!(
            answer.message.tool_calls[0].arguments,
            "{\"path\":\"a.md\"}"
        );
        assert_eq!(answer.usage.cached_tokens, 80);
        assert!((answer.usage.cost - 0.0012).abs() < 1e-9);
        let request = request.await.unwrap();
        assert!(request.starts_with("POST /chat/completions"));
        assert!(request.contains("authorization: Bearer test-key"));
    }

    #[tokio::test]
    async fn an_error_status_carries_the_body() {
        let (url, _request) = serve_once(
            "401 Unauthorized",
            "application/json",
            "{\"error\":\"bad key\"}",
        )
        .await;
        let client = Client::with_key(&url, "k".into());
        let options = ModelOptions::default();
        let routing = OpenRouterConfig::default();
        let error = client
            .chat(&request_with("m/x", &[], &options, &routing), |_| {})
            .await
            .unwrap_err();
        assert!(error.to_string().contains("401"));
        assert!(error.to_string().contains("bad key"));
    }

    #[test]
    fn chosen_providers_replace_routing_and_claude_gets_cache_control() {
        let options = ModelOptions {
            providers: vec!["deepinfra/fp4".into()],
            allow_fallbacks: false,
            reasoning_effort: Some("low".into()),
        };
        let routing = OpenRouterConfig {
            sort: Some("price".into()),
            ..OpenRouterConfig::default()
        };
        let request = request_with("anthropic/claude-x", &[], &options, &routing);
        let mut body = request_body(&request);
        add_openrouter_options(&mut body, &request);
        assert_eq!(
            body["provider"],
            json!({ "order": ["deepinfra/fp4"], "allow_fallbacks": false })
        );
        assert_eq!(body["reasoning"], json!({ "effort": "low" }));
        assert_eq!(body["cache_control"], json!({ "type": "ephemeral" }));
    }

    #[test]
    fn images_become_data_urls() {
        let message = Message {
            role: Role::User,
            parts: vec![
                Part::Text {
                    text: "what is this".into(),
                },
                Part::Image {
                    media_type: "image/png".into(),
                    data: "AAAA".into(),
                },
            ],
            tool_calls: Vec::new(),
            tool_call_id: None,
        };
        let json = message_json(&message);
        assert_eq!(
            json["content"][1]["image_url"]["url"],
            "data:image/png;base64,AAAA"
        );
    }
}
