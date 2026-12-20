//! Sessions that talk to each other. Each running session listens on a Unix
//! socket, `$XDG_RUNTIME_DIR/prodip/<pid>.sock` (else `<data_dir>/run/`),
//! removed when the session ends. The protocol is one JSON line per
//! connection and one JSON line back:
//!
//! - `{"type":"status"}` gives the session's `PeerStatus`;
//! - `{"type":"tail"}` gives `{"text": …}`, the last 40 lines of its transcript;
//! - `{"type":"message","from":…,"text":…}`, `{"type":"answer","approval":"once"|"deny"}`
//!   and `{"type":"stop"}` give `{"ok":true}` and reach the screen through
//!   the receiver `PeerServer::start` returns.
//!
//! tokio has no Unix sockets on Windows, so sessions there neither listen
//! nor reach others.

use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::PoisonError;
use std::sync::{Arc, Mutex};
#[cfg(unix)]
use std::time::Duration;

use serde::{Deserialize, Serialize};
#[cfg(unix)]
use serde_json::json;
#[cfg(unix)]
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
#[cfg(unix)]
use tokio::task::JoinHandle;

#[cfg(unix)]
use crate::Context;
use crate::{Error, Result, paths};

/// How long another session may take to answer.
#[cfg(unix)]
const TIMEOUT: Duration = Duration::from_secs(2);

/// Lines of transcript a `tail` request gets.
#[cfg(unix)]
const TAIL_LINES: usize = 40;

/// What a session tells others about itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PeerStatus {
    pub pid: u32,
    pub project: String,
    pub title: String,
    pub model: String,
    pub provider: String,
    pub state: PeerState,
    /// Such as the tool running or the question waiting.
    pub detail: String,
    pub cost_usd: f64,
    pub started_ms: u64,
    /// The project's git branch, empty outside a repository.
    pub branch: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerState {
    Working,
    /// Waiting for the user to answer a permission request or a question.
    Waiting,
    #[default]
    Idle,
}

/// What the screen keeps current for other sessions to read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PeerSnapshot {
    /// The pid is filled in when the status is sent.
    pub status: PeerStatus,
    /// The transcript as plain text; its last lines answer `tail`.
    pub transcript: String,
}

pub type SharedSnapshot = Arc<Mutex<PeerSnapshot>>;

/// A request from one session to another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum PeerRequest {
    Status,
    Tail,
    /// Text for the receiving session's conversation.
    Message {
        from: String,
        text: String,
    },
    /// Answers the receiving session's pending permission request.
    Answer {
        approval: PeerApproval,
    },
    /// Stops the receiving session's run, as Esc would.
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerApproval {
    Once,
    Deny,
}

/// What a session answered.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Reply {
    Status(PeerStatus),
    Tail { text: String },
    Done { ok: bool },
    Refused { error: String },
}

/// This session's socket; dropping it closes and removes the socket.
#[cfg(unix)]
pub struct PeerServer {
    path: PathBuf,
    task: JoinHandle<()>,
}

#[cfg(unix)]
impl PeerServer {
    /// Listens in the runtime folder. Status and tail requests are answered
    /// from `snapshot`; the others come out of the returned receiver.
    ///
    /// # Errors
    /// Fails when the runtime folder or the socket cannot be made.
    pub fn start(snapshot: SharedSnapshot) -> Result<(Self, mpsc::UnboundedReceiver<PeerRequest>)> {
        Self::start_in(&paths::runtime_dir()?, snapshot)
    }

    /// [`PeerServer::start`] with the sockets in `dir`.
    ///
    /// # Errors
    /// Fails when `dir` or the socket cannot be made.
    pub fn start_in(
        dir: &Path,
        snapshot: SharedSnapshot,
    ) -> Result<(Self, mpsc::UnboundedReceiver<PeerRequest>)> {
        std::fs::create_dir_all(dir).context(format!("creating {}", dir.display()))?;
        let path = socket_path(dir, std::process::id());
        // A socket left by an earlier process with this pid is stale.
        std::fs::remove_file(&path).ok();
        let listener =
            UnixListener::bind(&path).context(format!("listening on {}", path.display()))?;
        let (sender, receiver) = mpsc::unbounded_channel();
        let task = tokio::spawn(serve(listener, snapshot, sender));
        Ok((Self { path, task }, receiver))
    }
}

#[cfg(unix)]
impl Drop for PeerServer {
    fn drop(&mut self) {
        self.task.abort();
        std::fs::remove_file(&self.path).ok();
    }
}

#[cfg(unix)]
async fn serve(
    listener: UnixListener,
    snapshot: SharedSnapshot,
    requests: mpsc::UnboundedSender<PeerRequest>,
) {
    while let Ok((stream, _)) = listener.accept().await {
        let snapshot = Arc::clone(&snapshot);
        let requests = requests.clone();
        tokio::spawn(async move {
            // A peer that hangs up early only loses its own answer.
            let _ = answer(stream, &snapshot, &requests).await;
        });
    }
}

#[cfg(unix)]
async fn answer(
    stream: UnixStream,
    snapshot: &SharedSnapshot,
    requests: &mpsc::UnboundedSender<PeerRequest>,
) -> std::io::Result<()> {
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    tokio::time::timeout(TIMEOUT, stream.read_line(&mut line)).await??;
    let reply = match serde_json::from_str::<PeerRequest>(&line) {
        Ok(request) => reply_to(request, snapshot, requests),
        Err(error) => json!({ "error": format!("not a request: {error}") }),
    };
    let stream = stream.get_mut();
    stream.write_all(format!("{reply}\n").as_bytes()).await?;
    stream.shutdown().await
}

#[cfg(unix)]
fn reply_to(
    request: PeerRequest,
    snapshot: &SharedSnapshot,
    requests: &mpsc::UnboundedSender<PeerRequest>,
) -> serde_json::Value {
    let snapshot = snapshot
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    match request {
        PeerRequest::Status => {
            let status = PeerStatus {
                pid: std::process::id(),
                ..snapshot.status
            };
            json!(status)
        }
        PeerRequest::Tail => json!({ "text": last_lines(&snapshot.transcript, TAIL_LINES) }),
        other => {
            let delivered = requests.send(other).is_ok();
            if delivered {
                json!({ "ok": true })
            } else {
                json!({ "error": "the session is closing" })
            }
        }
    }
}

#[cfg(unix)]
fn last_lines(text: &str, count: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(count)..].join("\n")
}

/// The other running sessions, and this one, by pid. Sockets nobody listens
/// on any more are deleted.
///
/// # Errors
/// Fails when the runtime folder cannot be found or read.
pub async fn list() -> Result<Vec<PeerStatus>> {
    list_in(&paths::runtime_dir()?).await
}

/// [`list`] with the sockets in `dir`.
///
/// # Errors
/// Fails when `dir` exists but cannot be read.
#[cfg(unix)]
pub async fn list_in(dir: &Path) -> Result<Vec<PeerStatus>> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(Vec::new());
    };
    let mut peers = Vec::new();
    for entry in entries {
        let path = entry.context(format!("reading {}", dir.display()))?.path();
        if path.extension().is_none_or(|extension| extension != "sock") {
            continue;
        }
        if UnixStream::connect(&path).await.is_err() {
            std::fs::remove_file(&path).ok();
            continue;
        }
        // A session too busy to answer is left out this time.
        if let Ok(Reply::Status(status)) = ask(&path, &PeerRequest::Status).await {
            peers.push(status);
        }
    }
    peers.sort_by_key(|peer| peer.pid);
    Ok(peers)
}

/// Sends one request to the session with process id `pid`.
///
/// # Errors
/// Fails when no such session listens, or it does not answer in 2 s.
pub async fn send(pid: u32, request: &PeerRequest) -> Result<Reply> {
    send_in(&paths::runtime_dir()?, pid, request).await
}

/// [`send`] with the sockets in `dir`.
///
/// # Errors
/// Fails when no such session listens, or it does not answer in 2 s.
#[cfg(unix)]
pub async fn send_in(dir: &Path, pid: u32, request: &PeerRequest) -> Result<Reply> {
    ask(&socket_path(dir, pid), request).await
}

#[cfg(unix)]
async fn ask(path: &Path, request: &PeerRequest) -> Result<Reply> {
    let exchange = async {
        let mut stream = UnixStream::connect(path).await?;
        let line = format!("{}\n", json!(request));
        stream.write_all(line.as_bytes()).await?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await?;
        Ok::<String, std::io::Error>(answer)
    };
    let answer = tokio::time::timeout(TIMEOUT, exchange)
        .await
        .map_err(|_| Error::new(format!("{} gave no answer in 2 s", path.display())))?
        .context(format!("talking to {}", path.display()))?;
    serde_json::from_str(answer.trim())
        .context(format!("an odd answer from {}: {answer}", path.display()))
}

#[cfg(unix)]
fn socket_path(dir: &Path, pid: u32) -> PathBuf {
    dir.join(format!("{pid}.sock"))
}

#[cfg(not(unix))]
const NO_SOCKETS: &str =
    "sessions talk over Unix sockets, which Prodip has only on Linux and macOS";

#[cfg(not(unix))]
pub struct PeerServer;

#[cfg(not(unix))]
impl PeerServer {
    /// # Errors
    /// Always: Windows has no Unix sockets.
    pub fn start(
        _snapshot: SharedSnapshot,
    ) -> Result<(Self, mpsc::UnboundedReceiver<PeerRequest>)> {
        Err(Error::new(NO_SOCKETS))
    }
}

/// No session listens on Windows, so there is none to list.
///
/// # Errors
/// Never; the signature matches the Unix one.
#[cfg(not(unix))]
pub async fn list_in(_dir: &Path) -> Result<Vec<PeerStatus>> {
    Ok(Vec::new())
}

/// # Errors
/// Always: Windows has no Unix sockets.
#[cfg(not(unix))]
pub async fn send_in(_dir: &Path, _pid: u32, _request: &PeerRequest) -> Result<Reply> {
    Err(Error::new(NO_SOCKETS))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("prodip-peers-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[tokio::test]
    async fn a_session_answers_status_tail_and_passes_on_the_rest() {
        let dir = temp("talk");
        let snapshot = SharedSnapshot::default();
        snapshot.lock().unwrap().status.title = "Fix the parser".into();
        snapshot.lock().unwrap().transcript = (1..=50)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (server, mut requests) = PeerServer::start_in(&dir, Arc::clone(&snapshot)).unwrap();
        let pid = std::process::id();
        let peers = list_in(&dir).await.unwrap();
        assert_eq!(peers.len(), 1);
        assert_eq!(
            (peers[0].pid, peers[0].title.as_str()),
            (pid, "Fix the parser")
        );
        let Reply::Tail { text } = send_in(&dir, pid, &PeerRequest::Tail).await.unwrap() else {
            panic!("not a tail");
        };
        assert!(text.starts_with("line 11\n") && text.ends_with("line 50"));
        let message = PeerRequest::Message {
            from: "other".into(),
            text: "hi".into(),
        };
        assert_eq!(
            send_in(&dir, pid, &message).await.unwrap(),
            Reply::Done { ok: true }
        );
        assert_eq!(requests.recv().await, Some(message));
        drop(server);
        assert!(!socket_path(&dir, pid).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn stale_sockets_are_removed_when_listing() {
        let dir = temp("stale");
        std::fs::create_dir_all(&dir).unwrap();
        let stale = socket_path(&dir, 999_999);
        drop(std::os::unix::net::UnixListener::bind(&stale).unwrap());
        assert!(list_in(&dir).await.unwrap().is_empty());
        assert!(!stale.exists());
        assert!(send_in(&dir, 999_999, &PeerRequest::Stop).await.is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn requests_use_the_documented_json() {
        let answer: PeerRequest =
            serde_json::from_str(r#"{"type":"answer","approval":"once"}"#).unwrap();
        assert_eq!(
            answer,
            PeerRequest::Answer {
                approval: PeerApproval::Once
            }
        );
        assert_eq!(json!(PeerRequest::Stop).to_string(), r#"{"type":"stop"}"#);
    }
}
