//! `send_message`: lets the model write to another running Prodip session,
//! found by its process id or title (see `peers.rs`).

use std::path::PathBuf;
use std::sync::PoisonError;

use serde_json::{Value, json};

use super::required_str;
use crate::peers::{self, PeerRequest, PeerStatus, Reply, SharedSnapshot};
use crate::tool::{BoxFuture, Effect, Request, Tool, ToolContext, ToolOutput};

pub struct SendMessage {
    /// This session's status, for the sender's name.
    pub snapshot: SharedSnapshot,
    /// Where the sessions' sockets are, `paths::runtime_dir()`.
    pub runtime_dir: PathBuf,
}

impl Tool for SendMessage {
    fn name(&self) -> &'static str {
        "send_message"
    }

    fn description(&self) -> &'static str {
        "Send a message to another running Prodip session, named by its pid or title. Use it \
when the user asks you to coordinate with another session."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "to": { "type": "string", "description": "The session's pid or title" },
                "text": { "type": "string" },
            },
            "required": ["to", "text"],
        })
    }

    /// The subject names the session and the text, so the user sees what
    /// would be sent before allowing it.
    fn request(&self, arguments: &Value) -> Request {
        let argument = |key| {
            arguments
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
        };
        Request {
            tool: "SendMessage".to_string(),
            subject: format!("{}: {}", argument("to"), argument("text")),
            effect: Effect::Network,
        }
    }

    fn run<'a>(&'a self, arguments: Value, _context: &'a ToolContext) -> BoxFuture<'a, ToolOutput> {
        Box::pin(async move {
            let (to, text) = match (
                required_str(&arguments, "to"),
                required_str(&arguments, "text"),
            ) {
                (Ok(to), Ok(text)) => (to, text),
                (Err(message), _) | (_, Err(message)) => return ToolOutput::error(message),
            };
            match self.send(to, text).await {
                Ok(sent) => ToolOutput::text(sent),
                Err(message) => ToolOutput::error(message),
            }
        })
    }
}

impl SendMessage {
    async fn send(&self, to: &str, text: &str) -> Result<String, String> {
        let sessions = peers::list_in(&self.runtime_dir)
            .await
            .map_err(|error| error.to_string())?;
        let peer = find_peer(&sessions, to, std::process::id())?;
        let request = PeerRequest::Message {
            from: self.own_name(),
            text: text.to_string(),
        };
        match peers::send_in(&self.runtime_dir, peer.pid, &request).await {
            Ok(Reply::Done { ok: true }) => {
                Ok(format!("Sent to session {} ({}).", peer.pid, peer.title))
            }
            Ok(reply) => Err(format!(
                "Session {} refused the message: {reply:?}",
                peer.pid
            )),
            Err(error) => Err(error.to_string()),
        }
    }

    /// This session's title, else its pid.
    fn own_name(&self) -> String {
        let snapshot = self.snapshot.lock().unwrap_or_else(PoisonError::into_inner);
        if snapshot.status.title.is_empty() {
            return std::process::id().to_string();
        }
        snapshot.status.title.clone()
    }
}

/// The session `to` names, by pid or by title (any case), never this one.
fn find_peer<'a>(
    sessions: &'a [PeerStatus],
    to: &str,
    own_pid: u32,
) -> Result<&'a PeerStatus, String> {
    let to = to.trim();
    let others: Vec<&PeerStatus> = sessions.iter().filter(|peer| peer.pid != own_pid).collect();
    others
        .iter()
        .find(|peer| peer.pid.to_string() == to)
        .or_else(|| {
            others
                .iter()
                .find(|peer| peer.title.eq_ignore_ascii_case(to))
        })
        .copied()
        .ok_or_else(|| {
            let names: Vec<String> = others
                .iter()
                .map(|peer| format!("{} ({})", peer.pid, peer.title))
                .collect();
            format!(
                "No other session is called \"{to}\". Running: {}",
                names.join(", ")
            )
        })
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::config::SandboxConfig;
    use crate::peers::PeerServer;

    fn session(pid: u32, title: &str) -> PeerStatus {
        PeerStatus {
            pid,
            title: title.to_string(),
            ..PeerStatus::default()
        }
    }

    #[test]
    fn peers_are_found_by_pid_or_title_but_never_self() {
        let sessions = [session(1, "Me"), session(2, "Docs"), session(3, "Parser")];
        assert_eq!(find_peer(&sessions, "3", 1).unwrap().pid, 3);
        assert_eq!(find_peer(&sessions, "docs", 1).unwrap().pid, 2);
        let error = find_peer(&sessions, "Me", 1).unwrap_err();
        assert!(
            error.contains("2 (Docs)") && !error.contains("1 (Me)"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_message_to_this_sessions_own_socket_is_refused() {
        let dir = std::env::temp_dir().join(format!("prodip-send-{}", std::process::id()));
        let snapshot = SharedSnapshot::default();
        let (_server, _requests) = PeerServer::start_in(&dir, Arc::clone(&snapshot)).unwrap();
        let tool = SendMessage {
            snapshot,
            runtime_dir: dir.clone(),
        };
        let context = ToolContext {
            project_dir: dir.clone(),
            session_dir: dir.clone(),
            sandbox: SandboxConfig::default(),
            events: None,
        };
        let output = tool
            .run(
                json!({ "to": std::process::id().to_string(), "text": "hi" }),
                &context,
            )
            .await;
        assert!(
            output.is_error && output.text.contains("No other session"),
            "{}",
            output.text
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
