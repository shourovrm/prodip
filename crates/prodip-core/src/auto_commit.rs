//! Automatic commits: after a turn that changed files in the user's git
//! repository, those files are committed with a message the background
//! model writes from the turn's diff.

use std::path::Path;

use crate::chat::ChatRequest;
use crate::client::Client;
use crate::config::{CommitStyle, ModelOptions, OpenRouterConfig};
use crate::message::{Message, Usage};
use crate::{Error, Result, compact, git};

/// The diff the model reads is cut to this many characters.
const DIFF_CHARS: usize = 12_000;

/// What to commit.
pub struct Changes<'a> {
    pub project_dir: &'a Path,
    /// Paths relative to the project, deleted ones included.
    pub files: &'a [String],
    pub diff: &'a str,
    pub style: CommitStyle,
}

/// A commit that was made.
#[derive(Debug, Clone, PartialEq)]
pub struct Commit {
    pub hash: String,
    pub message: String,
    /// The usage of writing the message.
    pub usage: Usage,
}

/// Stages `changes.files` and commits them alone, leaving anything else
/// the user staged as it was. Returns `None` outside a git repository.
///
/// # Errors
/// Fails when the model cannot write a message or git fails.
pub async fn commit(
    client: &Client,
    model: &str,
    routing: &OpenRouterConfig,
    changes: &Changes<'_>,
) -> Result<Option<Commit>> {
    if changes.files.is_empty() || !git::is_repository(changes.project_dir).await {
        return Ok(None);
    }
    let (message, usage) = write_message(client, model, routing, changes).await?;
    let mut add = vec!["add", "--all", "--"];
    add.extend(changes.files.iter().map(String::as_str));
    git::run(changes.project_dir, &[], &add).await?;
    let mut commit = vec!["commit", "--quiet", "-m", message.as_str(), "--"];
    commit.extend(changes.files.iter().map(String::as_str));
    git::run(changes.project_dir, &[], &commit).await?;
    let hash = git::run(changes.project_dir, &[], &["rev-parse", "--short", "HEAD"]).await?;
    Ok(Some(Commit {
        hash: hash.trim().to_string(),
        message,
        usage,
    }))
}

async fn write_message(
    client: &Client,
    model: &str,
    routing: &OpenRouterConfig,
    changes: &Changes<'_>,
) -> Result<(String, Usage)> {
    let messages = [
        Message::system(instructions(changes.style)),
        Message::user(compact::cut(changes.diff, DIFF_CHARS)),
    ];
    let request = ChatRequest {
        model,
        messages: &messages,
        tools: &[],
        options: &ModelOptions::default(),
        routing,
        sticky_provider: None,
    };
    let answer = client.chat(&request, |_| {}).await?;
    let message = clean(&answer.message.text(), changes.style);
    if message.is_empty() {
        return Err(Error::new("the model wrote an empty commit message"));
    }
    Ok((message, answer.usage))
}

fn instructions(style: CommitStyle) -> String {
    let shape = match style {
        CommitStyle::Concise => {
            "one line: a Conventional Commits prefix (feat:, fix:, docs:, refactor:, test:, chore:) \
             and two to five words"
        }
        CommitStyle::Medium => {
            "one line of at most 72 characters: a Conventional Commits prefix (feat:, fix:, docs:, \
             refactor:, test:, chore:) and an imperative summary"
        }
        CommitStyle::Large => {
            "a subject line of at most 72 characters with a Conventional Commits prefix, an empty \
             line, then two to five short lines saying what changed and why"
        }
    };
    format!(
        "Write a git commit message for the diff below: {shape}. Answer with the message alone, \
         without quotes or code fences."
    )
}

/// The message without code fences, cut to one line unless it is large.
fn clean(answer: &str, style: CommitStyle) -> String {
    let text = answer.trim().trim_matches('`').trim();
    if style == CommitStyle::Large {
        return text.to_string();
    }
    text.lines().next().unwrap_or_default().trim().to_string()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::*;
    use crate::test_server::serve_sequence;

    async fn git_in(dir: &Path, args: &[&str]) -> String {
        git::run(dir, &[], args).await.unwrap()
    }

    #[test]
    fn messages_are_cut_to_their_style() {
        assert_eq!(
            clean("```\nfix: a\nbody\n```", CommitStyle::Medium),
            "fix: a"
        );
        assert_eq!(
            clean("feat: b\n\nwhy", CommitStyle::Large),
            "feat: b\n\nwhy"
        );
    }

    #[tokio::test]
    async fn only_the_turns_files_are_committed() {
        let project =
            std::env::temp_dir().join(format!("prodip-autocommit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&project);
        fs::create_dir_all(&project).unwrap();
        git::init_test_repository(&project).await;
        fs::write(project.join("turn.txt"), "changed").unwrap();
        fs::write(project.join("mine.txt"), "the user's").unwrap();
        let fragment = json!({ "choices": [{ "delta": { "content": "feat: add turn.txt" } }] });
        let url = serve_sequence(vec![format!("data: {fragment}\n\ndata: [DONE]\n\n")]).await;
        let client = Client::with_key(&url, "test".into());
        let changes = Changes {
            project_dir: &project,
            files: &["turn.txt".to_string()],
            diff: "+changed",
            style: CommitStyle::Medium,
        };
        let commit = commit(&client, "m/x", &OpenRouterConfig::default(), &changes)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(commit.message, "feat: add turn.txt");
        let committed = git_in(&project, &["show", "--name-only", "--format=%s", "HEAD"]).await;
        assert_eq!(committed.trim(), "feat: add turn.txt\n\nturn.txt");
        let status = git_in(&project, &["status", "--porcelain"]).await;
        assert_eq!(status.trim(), "?? mine.txt");
        fs::remove_dir_all(&project).unwrap();
    }
}
