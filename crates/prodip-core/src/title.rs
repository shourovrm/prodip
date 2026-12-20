//! Session titles, as in Claude Code: after the first answer, the cheap
//! background model names the session in a few words for the session list.

use crate::chat::ChatRequest;
use crate::client::Client;
use crate::config::{ModelOptions, OpenRouterConfig};
use crate::message::{Message, Usage};
use crate::{Error, Result};

const TITLE_PROMPT: &str = "Write a title of 3 to 6 words for the conversation below. Answer \
with the title alone: no quotes, no full stop. Use the language the user writes in.";

pub struct Title {
    pub text: String,
    pub usage: Usage,
}

/// Asks `model` for a title of `first_exchange`, the user's first message
/// and the answer as plain text.
///
/// # Errors
/// Fails when the model cannot be reached or answers with no text.
pub async fn generate(
    client: &Client,
    model: &str,
    routing: &OpenRouterConfig,
    first_exchange: &str,
) -> Result<Title> {
    let messages = [Message::system(TITLE_PROMPT), Message::user(first_exchange)];
    let request = ChatRequest {
        model,
        messages: &messages,
        tools: &[],
        options: &ModelOptions::default(),
        routing,
        sticky_provider: None,
    };
    let answer = client.chat(&request, |_| {}).await?;
    let text = clean(&answer.message.text());
    if text.is_empty() {
        return Err(Error::new("the model wrote an empty title"));
    }
    Ok(Title {
        text,
        usage: answer.usage,
    })
}

/// The first line, without the quotes and full stop models add anyway.
fn clean(answer: &str) -> String {
    let first_line = answer.trim().lines().next().unwrap_or_default();
    first_line
        .trim_matches(|c: char| c == '"' || c == '\'' || c == '.' || c == '*' || c.is_whitespace())
        .to_string()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::test_server::serve_sequence;

    #[test]
    fn quotes_and_extra_lines_are_dropped() {
        assert_eq!(clean("\"Fix the parser.\"\nbecause"), "Fix the parser");
    }

    #[tokio::test]
    async fn the_title_comes_from_the_model() {
        let fragment = json!({ "choices": [{ "delta": { "content": "Build fix" } }] });
        let url = serve_sequence(vec![format!("data: {fragment}\n\ndata: [DONE]\n\n")]).await;
        let client = Client::with_key(&url, "test".into());
        let title = generate(&client, "m/x", &OpenRouterConfig::default(), "User: fix it")
            .await
            .unwrap();
        assert_eq!(title.text, "Build fix");
    }
}
