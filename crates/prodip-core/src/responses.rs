//! One streamed answer through `OpenAI`'s Responses API, which its
//! sign-in tokens require and Meta uses. The conversation goes out as a list
//! of items: messages, the model's tool calls, and their results. The answer
//! streams back as typed events; a tool call arrives whole in
//! `response.output_item.done`, and `response.completed` ends the stream.

use serde_json::{Value, json};

use crate::chat::{Answer, ChatRequest, Delta};
use crate::client::Client;
use crate::message::{Message, Part, Role, ToolCall, Usage};
use crate::sse::SseLines;
use crate::tool::Tool;
use crate::{Context, Error, Result};

/// Streams one answer, calling `on_delta` for each piece of text or reasoning.
pub(crate) async fn chat(
    client: &Client,
    request: &ChatRequest<'_>,
    mut on_delta: impl FnMut(Delta) + Send,
) -> Result<Answer> {
    let mut response = client.post("/responses", &request_body(request)).await?;
    let mut lines = SseLines::default();
    let mut answer = AnswerBuilder::default();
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

/// The JSON body. Nothing is stored at `OpenAI` (`store: false`): each
/// request carries the whole conversation, as with chat completions.
#[must_use]
pub fn request_body(request: &ChatRequest<'_>) -> Value {
    let mut input = Vec::new();
    for message in request.messages {
        add_items(&mut input, message);
    }
    let mut body = json!({
        "model": request.model,
        "input": input,
        "stream": true,
        "store": false,
    });
    if !request.tools.is_empty() {
        body["tools"] = request
            .tools
            .iter()
            .map(|tool| tool_json(tool.as_ref()))
            .collect();
    }
    if let Some(effort) = &request.options.reasoning_effort {
        body["reasoning"] = json!({ "effort": effort, "summary": "auto" });
    }
    body
}

fn add_items(items: &mut Vec<Value>, message: &Message) {
    match message.role {
        Role::System => items.push(json!({ "role": "developer", "content": message.text() })),
        Role::User => {
            items.push(json!({ "role": "user", "content": user_content(&message.parts) }));
        }
        Role::Tool => items.push(json!({
            "type": "function_call_output",
            "call_id": message.tool_call_id,
            "output": message.text(),
        })),
        Role::Assistant => add_assistant_items(items, message),
    }
}

fn user_content(parts: &[Part]) -> Vec<Value> {
    let mut content = Vec::new();
    for part in parts {
        match part {
            Part::Text { text } => content.push(json!({ "type": "input_text", "text": text })),
            Part::Image { media_type, data } => content.push(json!({
                "type": "input_image",
                "image_url": format!("data:{media_type};base64,{data}"),
            })),
        }
    }
    content
}

/// The answer's text as a message, then each tool call as an item of its own.
fn add_assistant_items(items: &mut Vec<Value>, message: &Message) {
    let text = message.text();
    if !text.is_empty() {
        items.push(json!({
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "output_text", "text": text, "annotations": [] }],
        }));
    }
    for call in &message.tool_calls {
        items.push(json!({
            "type": "function_call",
            "call_id": call.id,
            "name": call.name,
            "arguments": call.arguments,
        }));
    }
}

/// `strict` is on by default in this API and would demand schemas ours do
/// not follow, so it is turned off.
fn tool_json(tool: &dyn Tool) -> Value {
    json!({
        "type": "function",
        "name": tool.name(),
        "description": tool.description(),
        "parameters": tool.parameters(),
        "strict": false,
    })
}

/// Collects stream events into one assistant message.
#[derive(Default)]
struct AnswerBuilder {
    text: String,
    tool_calls: Vec<ToolCall>,
    usage: Usage,
    finished: bool,
}

impl AnswerBuilder {
    fn add_payloads(
        &mut self,
        payloads: &[String],
        on_delta: &mut impl FnMut(Delta),
    ) -> Result<()> {
        for payload in payloads {
            // OpenRouter's copy of this API ends with [DONE], as chat completions do.
            if payload == "[DONE]" {
                continue;
            }
            let event: Value = serde_json::from_str(payload)
                .context(format!("parsing a stream event: {payload}"))?;
            if let Some(delta) = self.add(&event)? {
                on_delta(delta);
            }
        }
        Ok(())
    }

    /// Takes one event; returns the text or reasoning piece in it, if any.
    fn add(&mut self, event: &Value) -> Result<Option<Delta>> {
        let delta = event["delta"].as_str().filter(|text| !text.is_empty());
        match event["type"].as_str().unwrap_or_default() {
            "response.output_text.delta" => {
                let text = delta.unwrap_or_default();
                self.text.push_str(text);
                return Ok(delta.map(|text| Delta::Text(text.to_string())));
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                return Ok(delta.map(|text| Delta::Reasoning(text.to_string())));
            }
            "response.output_item.done" => self.add_tool_call(&event["item"]),
            "response.completed" | "response.incomplete" => {
                self.usage = parse_usage(&event["response"]["usage"]);
                self.finished = true;
            }
            "response.failed" => {
                let error = &event["response"]["error"];
                return Err(Error::new(format!("the model stream failed: {error}")));
            }
            "error" => return Err(Error::new(format!("the model stream failed: {event}"))),
            _ => {}
        }
        Ok(None)
    }

    fn add_tool_call(&mut self, item: &Value) {
        if item["type"] != "function_call" {
            return;
        }
        let text = |key: &str| item[key].as_str().unwrap_or_default().to_string();
        self.tool_calls.push(ToolCall {
            id: text("call_id"),
            name: text("name"),
            arguments: text("arguments"),
        });
    }

    fn finish(self) -> Result<Answer> {
        if !self.finished {
            return Err(Error::new("the answer stream ended before it was complete"));
        }
        Ok(Answer {
            message: Message::assistant(self.text, self.tool_calls),
            usage: self.usage,
            provider: None,
            price_error: None,
        })
    }
}

/// `OpenAI` reports tokens but no price, so the cost stays 0.
fn parse_usage(usage: &Value) -> Usage {
    let count = |pointer: &str| usage.pointer(pointer).and_then(Value::as_u64).unwrap_or(0);
    Usage {
        prompt_tokens: count("/input_tokens"),
        completion_tokens: count("/output_tokens"),
        cached_tokens: count("/input_tokens_details/cached_tokens"),
        reasoning_tokens: count("/output_tokens_details/reasoning_tokens"),
        cost: 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ModelOptions, OpenRouterConfig};
    use crate::providers::{self, OPENAI};
    use crate::test_server::serve_once;

    const STREAM: &str = concat!(
        "event: response.created\n",
        "data: {\"type\":\"response.created\"}\n\n",
        "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"thinking\"}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Let me \"}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"look.\"}\n\n",
        "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\",\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"a.md\\\"}\"}}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":100,\"output_tokens\":20,\"input_tokens_details\":{\"cached_tokens\":80}}}}\n\n",
    );

    fn request<'a>(
        messages: &'a [Message],
        options: &'a ModelOptions,
        routing: &'a OpenRouterConfig,
    ) -> ChatRequest<'a> {
        ChatRequest {
            model: "gpt-x",
            messages,
            tools: &[],
            options,
            routing,
            sticky_provider: None,
        }
    }

    #[tokio::test]
    async fn streams_text_reasoning_and_a_tool_call() {
        let (url, sent) = serve_once("200 OK", "text/event-stream", STREAM).await;
        let openai = providers::find(OPENAI).unwrap();
        let client = Client::with_provider_key(openai, &url, "token".into());
        let messages = [Message::user("read a.md")];
        let (options, routing) = (ModelOptions::default(), OpenRouterConfig::default());
        let mut deltas = Vec::new();
        let answer = client
            .chat(&request(&messages, &options, &routing), |delta| {
                deltas.push(delta);
            })
            .await
            .unwrap();
        assert_eq!(deltas[0], Delta::Reasoning("thinking".into()));
        assert_eq!(answer.message.text(), "Let me look.");
        assert_eq!(answer.message.tool_calls[0].id, "call_1");
        assert_eq!(
            answer.message.tool_calls[0].arguments,
            "{\"path\":\"a.md\"}"
        );
        assert_eq!(answer.usage.prompt_tokens, 100);
        assert_eq!(answer.usage.cached_tokens, 80);
        let sent = sent.await.unwrap();
        assert!(sent.starts_with("POST /responses"));
        assert!(sent.contains("\"store\":false"));
    }

    #[tokio::test]
    async fn a_stream_without_its_end_is_an_error() {
        let cut = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"Hal\"}\n\n";
        let (url, _sent) = serve_once("200 OK", "text/event-stream", cut).await;
        let client = Client::with_provider_key(providers::find(OPENAI).unwrap(), &url, "t".into());
        let (options, routing) = (ModelOptions::default(), OpenRouterConfig::default());
        let error = client
            .chat(&request(&[], &options, &routing), |_| {})
            .await
            .unwrap_err();
        assert!(error.to_string().contains("ended before"));
    }

    #[test]
    fn tool_calls_and_results_become_their_own_items() {
        let call = ToolCall {
            id: "call_1".into(),
            name: "read".into(),
            arguments: "{}".into(),
        };
        let mut result = Message::user("file text");
        result.role = Role::Tool;
        result.tool_call_id = Some("call_1".into());
        let messages = [
            Message::system("be brief"),
            Message::assistant("", vec![call]),
            result,
        ];
        let (options, routing) = (ModelOptions::default(), OpenRouterConfig::default());
        let body = request_body(&request(&messages, &options, &routing));
        assert_eq!(body["input"][0]["role"], "developer");
        assert_eq!(body["input"][1]["type"], "function_call");
        assert_eq!(body["input"][2]["type"], "function_call_output");
        assert_eq!(body["input"][2]["output"], "file text");
    }
}
