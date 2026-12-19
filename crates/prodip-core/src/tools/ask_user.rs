//! `ask_user`: asks the user one to four multiple-choice questions and
//! waits for the answers. Without a user, as in a headless run, the model is
//! told to decide on its own.

use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::agent::Event;
use crate::question::Question;
use crate::tool::{BoxFuture, Effect, Request, Tool, ToolContext, ToolOutput};

pub struct AskUser;

impl Tool for AskUser {
    fn name(&self) -> &'static str {
        "ask_user"
    }

    fn description(&self) -> &'static str {
        "Ask the user 1 to 4 multiple-choice questions when a choice is theirs to make. \
Each offers 2 to 4 options; the user can also type their own answer."
    }

    fn parameters(&self) -> Value {
        let option = json!({
            "type": "object",
            "properties": {
                "label": { "type": "string" },
                "description": { "type": "string" },
            },
            "required": ["label", "description"],
        });
        let question = json!({
            "type": "object",
            "properties": {
                "question": { "type": "string" },
                "header": { "type": "string", "description": "A label of one or two words" },
                "options": { "type": "array", "items": option, "minItems": 2, "maxItems": 4 },
                "multi_select": { "type": "boolean" },
            },
            "required": ["question", "header", "options"],
        });
        json!({
            "type": "object",
            "properties": {
                "questions": { "type": "array", "items": question, "minItems": 1, "maxItems": 4 },
            },
            "required": ["questions"],
        })
    }

    fn request(&self, arguments: &Value) -> Request {
        Request {
            tool: "AskUser".to_string(),
            subject: arguments["questions"][0]["question"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            effect: Effect::ReadOnly,
        }
    }

    fn run<'a>(&'a self, arguments: Value, context: &'a ToolContext) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let questions = match parse_questions(arguments) {
                Ok(questions) => questions,
                Err(message) => return ToolOutput::error(message),
            };
            let Some(events) = &context.events else {
                return ToolOutput::error(
                    "No user is available to answer. Decide yourself and say what you assumed.",
                );
            };
            let (reply, answer) = oneshot::channel();
            let event = Event::Question {
                questions: questions.clone(),
                reply,
            };
            if events.send(event).is_err() {
                return ToolOutput::error("The screen is closed; no one can answer.");
            }
            match answer.await {
                Ok(Some(answers)) => ToolOutput::text(answer_text(&questions, &answers)),
                // A dropped reply is the screen going away mid-question.
                Ok(None) | Err(_) => ToolOutput::text(
                    "The user dismissed the questions. Go on with your best judgment or ask in plain text.",
                ),
            }
        })
    }
}

/// The questions, checked against the limits the schema states.
fn parse_questions(mut arguments: Value) -> Result<Vec<Question>, String> {
    let questions: Vec<Question> = serde_json::from_value(arguments["questions"].take())
        .map_err(|error| format!("questions: {error}"))?;
    if !(1..=4).contains(&questions.len()) {
        return Err("ask 1 to 4 questions".to_string());
    }
    if let Some(question) = questions
        .iter()
        .find(|question| !(2..=4).contains(&question.options.len()))
    {
        return Err(format!("\"{}\" needs 2 to 4 options", question.question));
    }
    Ok(questions)
}

fn answer_text(questions: &[Question], answers: &[String]) -> String {
    let mut lines = vec!["The user answered:".to_string()];
    for (question, answer) in questions.iter().zip(answers) {
        lines.push(format!("- {} {answer}", question.question));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tokio::sync::mpsc;

    use super::*;
    use crate::config::SandboxConfig;

    fn arguments(option_count: usize) -> Value {
        let options: Vec<Value> = (0..option_count)
            .map(|index| json!({ "label": format!("o{index}"), "description": "d" }))
            .collect();
        json!({ "questions": [{ "question": "Which?", "header": "Pick", "options": options }] })
    }

    fn context(events: Option<crate::agent::Events>) -> ToolContext {
        ToolContext {
            project_dir: PathBuf::from("/tmp"),
            session_dir: PathBuf::from("/tmp"),
            sandbox: SandboxConfig::default(),
            events,
        }
    }

    #[test]
    fn option_counts_are_checked() {
        assert!(parse_questions(arguments(2)).is_ok());
        assert!(
            parse_questions(arguments(1))
                .unwrap_err()
                .contains("2 to 4")
        );
        assert!(parse_questions(json!({ "questions": [] })).is_err());
    }

    async fn pick_second_option(mut receiver: mpsc::UnboundedReceiver<Event>) {
        let Some(Event::Question { questions, reply }) = receiver.recv().await else {
            panic!("expected a question");
        };
        assert_eq!(questions[0].header, "Pick");
        reply.send(Some(vec!["o1".to_string()])).unwrap();
    }

    #[tokio::test]
    async fn the_answer_comes_back_from_the_screen() {
        let (sender, receiver) = mpsc::unbounded_channel();
        tokio::spawn(pick_second_option(receiver));
        let output = AskUser.run(arguments(2), &context(Some(sender))).await;
        assert_eq!(output.text, "The user answered:\n- Which? o1");
    }

    #[tokio::test]
    async fn without_a_user_the_model_decides() {
        let output = AskUser.run(arguments(2), &context(None)).await;
        assert!(output.is_error);
        assert!(output.text.contains("No user"));
    }
}
