//! Compaction, as in Claude Code: the conversation so far is replaced by a
//! summary the model writes, so a long session fits the context window
//! again. It runs on `/compact`, or by itself when the last prompt filled
//! `compact.at_percent` of the model's context window.

use std::fmt::Write as _;

use serde_json::Value;

use crate::chat::ChatRequest;
use crate::client::Client;
use crate::config::{ModelOptions, OpenRouterConfig};
use crate::message::{Message, Part, Role, Usage};
use crate::{Context, Error, Result};

/// Tool results are long; the summary needs only their start.
const TOOL_RESULT_CHARS: usize = 2_000;
const TOOL_ARGUMENT_CHARS: usize = 500;

const SUMMARY_PROMPT: &str = "Write a summary of the conversation below so that the work can \
continue from the summary alone. Include the user's requests and intent, the decisions made, \
the files read or changed with their important details, errors met and how they were fixed, \
what is being worked on now, and the next step if one was agreed. Keep exact file paths, \
names, commands and error messages. Write in the language the user writes in.";

/// The message that stands for the compacted part of a conversation.
#[must_use]
pub fn summary_message(summary: &str) -> Message {
    Message::user(format!(
        "This session continues an earlier conversation, compacted to this summary:\n\n{summary}"
    ))
}

const RESUME_NOTE: &str = "(The conversation above was compacted while you were working on \
this request; continue it.)";

/// The request a turn started with, repeated after a summary written in the
/// middle of that turn, so the model goes on with it instead of asking what
/// to do next.
#[must_use]
pub fn resumed_request(request: &Message) -> Message {
    let mut resumed = request.clone();
    resumed.parts.push(Part::Text {
        text: format!("\n\n{RESUME_NOTE}"),
    });
    resumed
}

/// Whether a prompt of `prompt_tokens` filled `at_percent` of the window.
#[must_use]
pub fn is_due(prompt_tokens: u64, context_window: u64, at_percent: u8) -> bool {
    context_window > 0 && prompt_tokens * 100 >= context_window * u64::from(at_percent)
}

/// The smallest context window among the model's providers, so the
/// threshold holds whichever provider answers.
///
/// # Errors
/// Fails when `OpenRouter` cannot be reached or does not know the model,
/// and for other providers, which do not report context windows.
pub async fn context_window(client: &Client, model: &str) -> Result<u64> {
    if client.provider().id == crate::providers::ANONROUTER {
        let models = crate::anonrouter::models(&crate::anonrouter::catalog().await?);
        let listed = models.iter().find(|listed| listed.id == model);
        return listed
            .map(|listed| listed.context_length)
            .filter(|window| *window > 0)
            .context(format!(
                "AnonRouter's catalog gives no context window for {model}"
            ));
    }
    if !client.is_openrouter() {
        return Err(Error::new(format!(
            "{} does not report context windows; set compact.context_window in config.toml",
            client.provider().name
        )));
    }
    let answer = client
        .get_json(&format!("/models/{model}/endpoints"))
        .await?;
    smallest_window(&answer).context(format!("OpenRouter gave no context length for {model}"))
}

fn smallest_window(answer: &Value) -> Option<u64> {
    let endpoints = answer["data"]["endpoints"].as_array()?;
    endpoints
        .iter()
        .filter_map(|endpoint| endpoint["context_length"].as_u64())
        .min()
}

pub struct Summary {
    pub text: String,
    pub usage: Usage,
}

/// The two messages that ask for a summary of `messages`. `focus` is what
/// the user asked the summary to keep, as in `/compact keep the test plan`.
#[must_use]
pub fn summary_request(messages: &[Message], focus: Option<&str>) -> [Message; 2] {
    let mut instructions = SUMMARY_PROMPT.to_string();
    if let Some(focus) = focus.filter(|focus| !focus.trim().is_empty()) {
        let _ = write!(instructions, "\nKeep especially: {focus}");
    }
    [
        Message::system(instructions),
        Message::user(transcript(messages)),
    ]
}

/// Sends a `summary_request` to `model`.
///
/// # Errors
/// Fails when the model cannot be reached or answers with no text.
pub async fn summarize(
    client: &Client,
    model: &str,
    routing: &OpenRouterConfig,
    request: &[Message],
) -> Result<Summary> {
    let request = ChatRequest {
        model,
        messages: request,
        tools: &[],
        options: &ModelOptions::default(),
        routing,
        sticky_provider: None,
    };
    let answer = client.chat(&request, |_| {}).await?;
    let text = answer.message.text();
    if text.trim().is_empty() {
        return Err(crate::Error::new("the model wrote an empty summary"));
    }
    Ok(Summary {
        text,
        usage: answer.usage,
    })
}

/// The conversation as plain text, with tool calls and results cut short.
#[must_use]
pub fn transcript(messages: &[Message]) -> String {
    let mut out = String::new();
    for message in messages {
        let label = match message.role {
            Role::System => "System",
            Role::User => "User",
            Role::Assistant => "Assistant",
            Role::Tool => "Tool result",
        };
        let mut text = message.text();
        if message.role == Role::Tool {
            text = cut(&text, TOOL_RESULT_CHARS);
        }
        if message
            .parts
            .iter()
            .any(|part| matches!(part, Part::Image { .. }))
        {
            text.push_str(" [image]");
        }
        let _ = writeln!(out, "{label}: {text}");
        for call in &message.tool_calls {
            let _ = writeln!(
                out,
                "Assistant called {}({})",
                call.name,
                cut(&call.arguments, TOOL_ARGUMENT_CHARS)
            );
        }
    }
    out
}

/// The first `limit` characters of `text`, marked when cut.
pub(crate) fn cut(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((cut_at, _)) => format!("{} […]", &text[..cut_at]),
        None => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::message::ToolCall;

    #[test]
    fn compaction_is_due_at_the_configured_share_of_the_window() {
        assert!(!is_due(49_999, 100_000, 50));
        assert!(is_due(50_000, 100_000, 50));
        assert!(!is_due(10, 0, 50), "an unknown window never triggers");
    }

    #[test]
    fn the_transcript_cuts_tool_results_and_names_calls() {
        let call = ToolCall {
            id: "c".into(),
            name: "read".into(),
            arguments: r#"{"path":"a.rs"}"#.into(),
        };
        let messages = [
            Message::user("fix a.rs"),
            Message::assistant("", vec![call]),
            Message::tool_result("c", "x".repeat(3_000)),
        ];
        let text = transcript(&messages);
        assert!(text.starts_with(
            "User: fix a.rs\nAssistant: \nAssistant called read({\"path\":\"a.rs\"})\n"
        ));
        assert!(text.contains(" […]"));
        assert!(text.len() < 2_200);
    }

    #[test]
    fn the_smallest_provider_window_is_used() {
        let answer =
            json!({"data": {"endpoints": [{"context_length": 1_000}, {"context_length": 500}]}});
        assert_eq!(smallest_window(&answer), Some(500));
    }
}
