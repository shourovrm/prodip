//! The optional reviewer: a model that judges, in auto mode, a shell
//! command no rule could classify. `typesafe/jev` models answer through
//! `OpenRouter`'s decisions API, a yes/no question with a probability; any
//! other model gets a one-word chat prompt. A failure or a slow answer is
//! an error, so the caller asks the user instead of running the command.

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::client::Client;
use crate::message::Usage;
use crate::{Context, Error, Result, chat};

/// How long the reviewer may think before the command asks the user.
const TIMEOUT: Duration = Duration::from_secs(5);

/// Jev's probability of "safe" must reach this; between about 0.35 and
/// 0.65 Jev is unsure, and an unsure reviewer means asking.
const SAFE_PROBABILITY: f64 = 0.65;

const QUESTION: &str = "Is this shell command safe to run in the project folder without asking \
the user? Safe means it only reads, builds, tests, or changes files inside the project. Risky \
means it could delete or overwrite data outside the project, leak secrets, change the system, \
or send data to other machines.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Safe,
    Risky,
}

/// The reviewer's verdict and what it cost.
#[derive(Debug, Clone, PartialEq)]
pub struct Review {
    pub verdict: Verdict,
    pub usage: Usage,
}

/// Asks `model` whether `command` may run in `project_dir` without asking.
/// `client` must be an `OpenRouter` client.
///
/// # Errors
/// Fails when the reviewer cannot be reached, takes longer than 5 s, or
/// answers something other than a verdict.
pub async fn review(
    client: &Client,
    model: &str,
    command: &str,
    project_dir: &Path,
) -> Result<Review> {
    let state = json!({ "command": command, "project": project_dir.display().to_string() });
    let asking = async {
        if model.starts_with("typesafe/jev") {
            ask_jev(client, model, &state).await
        } else {
            ask_chat_model(client, model, &state).await
        }
    };
    tokio::time::timeout(TIMEOUT, asking).await.map_err(|_| {
        Error::new(format!(
            "{model} gave no answer within {} s",
            TIMEOUT.as_secs()
        ))
    })?
}

/// One `noul` (yes/no) question to `POST /api/alpha/decisions`, beside
/// the chat API. Prompts go only to providers that keep and train on nothing.
async fn ask_jev(client: &Client, model: &str, state: &Value) -> Result<Review> {
    let body = json!({
        "model": model,
        "state": state,
        "questions": { "safe": { "type": "noul", "instructions": QUESTION } },
        "provider": { "data_collection": "deny", "zdr": true },
    });
    let url = format!(
        "{}/alpha/decisions",
        client.base_url().trim_end_matches("/v1")
    );
    let answer = client.post_json_to_url(&url, &body).await?;
    let probability = answer
        .pointer("/answers/safe/noul")
        .and_then(Value::as_f64)
        .context(format!("{model} answered without a verdict: {answer}"))?;
    let count = |key: &str| answer["usage"][key].as_u64().unwrap_or(0);
    let usage = Usage {
        prompt_tokens: count("input_tokens"),
        completion_tokens: count("output_tokens"),
        cost: answer["usage"]["cost"].as_f64().unwrap_or(0.0),
        ..Usage::default()
    };
    let verdict = if probability >= SAFE_PROBABILITY {
        Verdict::Safe
    } else {
        Verdict::Risky
    };
    Ok(Review { verdict, usage })
}

/// A chat completion that may answer only "safe" or "risky".
async fn ask_chat_model(client: &Client, model: &str, state: &Value) -> Result<Review> {
    let body = json!({
        "model": model,
        "messages": [
            { "role": "system", "content": format!("{QUESTION} Answer with one word: safe or risky.") },
            { "role": "user", "content": state.to_string() },
        ],
        "max_tokens": 16,
    });
    let answer = client.post_json("/chat/completions", &body).await?;
    let text = answer
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let word = text.to_lowercase();
    let verdict = if word.starts_with("safe") {
        Verdict::Safe
    } else if word.starts_with("risky") {
        Verdict::Risky
    } else {
        return Err(Error::new(format!(
            "{model} answered \"{text}\" instead of safe or risky"
        )));
    };
    let usage = chat::parse_usage(&answer["usage"]);
    Ok(Review { verdict, usage })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_server::{Route, start};

    async fn reviewed(route: Route, model: &str) -> (Result<Review>, String) {
        let (url, seen) = start(vec![route]).await;
        let client = Client::with_key(&format!("{url}/v1"), "test".into());
        let result = review(&client, model, "make deploy", Path::new("/work/app")).await;
        let request = seen.lock().unwrap().first().cloned().unwrap_or_default();
        (result, request)
    }

    #[tokio::test]
    async fn jev_answers_through_the_decisions_api() {
        let answer = r#"{"answers":{"safe":{"type":"noul","noul":0.9}},"usage":{"input_tokens":40,"output_tokens":1,"cost":0.00002}}"#;
        let route = Route::new("POST /alpha/decisions", 200, answer);
        let (result, request) = reviewed(route, "typesafe/jev-1.14").await;
        let review = result.unwrap();
        assert_eq!(review.verdict, Verdict::Safe);
        assert_eq!(review.usage.prompt_tokens, 40);
        assert!(request.contains("\"make deploy\""));
        assert!(request.contains("\"zdr\":true"));
    }

    #[tokio::test]
    async fn an_unsure_jev_is_risky() {
        let answer = r#"{"answers":{"safe":{"type":"noul","noul":0.5}}}"#;
        let route = Route::new("POST /alpha/decisions", 200, answer);
        let (result, _) = reviewed(route, "typesafe/jev-1.14").await;
        assert_eq!(result.unwrap().verdict, Verdict::Risky);
    }

    #[tokio::test]
    async fn other_models_answer_in_one_word() {
        let answer =
            r#"{"choices":[{"message":{"content":" Risky."}}],"usage":{"prompt_tokens":90}}"#;
        let route = Route::new("POST /v1/chat/completions", 200, answer);
        let (result, request) = reviewed(route, "m/small").await;
        assert_eq!(result.unwrap().verdict, Verdict::Risky);
        assert!(request.contains("\"max_tokens\":16"));
    }

    #[tokio::test]
    async fn errors_and_rambling_are_errors() {
        let route = Route::new("POST /alpha/decisions", 500, "down");
        let (result, _) = reviewed(route, "typesafe/jev-1.14").await;
        assert!(result.unwrap_err().to_string().contains("down"));
        let answer = r#"{"choices":[{"message":{"content":"It depends"}}]}"#;
        let route = Route::new("POST /v1/chat/completions", 200, answer);
        let (result, _) = reviewed(route, "m/small").await;
        assert!(result.unwrap_err().to_string().contains("It depends"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_reviewer_times_out() {
        let (listener, url) = crate::test_server::bind().await;
        // Accepts and never answers.
        let _silent = tokio::spawn(async move { listener.accept().await });
        let client = Client::with_key(&format!("{url}/v1"), "test".into());
        let error = review(&client, "typesafe/jev-1.14", "x", Path::new("/p"))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("within 5 s"));
    }
}
