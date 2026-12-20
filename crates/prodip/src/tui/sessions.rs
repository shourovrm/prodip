//! Other Prodip sessions on this computer. This session listens on a
//! socket, so the others can list it, read its work, message it, answer its
//! permission question or stop its run; the others are listed every few
//! seconds for the status bar, the notice strip and the `/sessions`
//! dashboard.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use prodip_core::agent::{Approval, Inbox, PeerMessage};
use prodip_core::peers::{
    self, PeerApproval, PeerRequest, PeerServer, PeerSnapshot, PeerState, PeerStatus, Reply,
    SharedSnapshot,
};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use super::transcript::call_summary;
use super::view::{Ui, Window};

const LIST_EVERY: Duration = Duration::from_secs(3);
const TAIL_WIDTH: usize = 80;
const TAIL_LINES: usize = 40;

pub struct Peers {
    /// Kept for the whole session: dropping it removes the socket.
    _server: Option<PeerServer>,
    snapshot: SharedSnapshot,
    sender: UnboundedSender<PeerEvent>,
    /// The session the dashboard shows; its transcript is read with the list.
    watched: Arc<Mutex<Option<u32>>>,
    /// Where messages from other sessions wait for the agent's next model call.
    inbox: Inbox,
}

/// What the background listing found, or how a request to another session went.
pub enum Update {
    Listed(Vec<PeerStatus>),
    Tail { pid: u32, text: String },
    Done(String),
}

pub enum PeerEvent {
    Request(PeerRequest),
    Update(Update),
}

/// What the loop running the agent should do after a peer event.
#[derive(Debug, PartialEq, Eq)]
pub enum Reaction {
    Nothing,
    /// Stop the run, as Esc would.
    Stop,
    /// Start a turn so the agent reads a message that came while idle.
    Answer(String),
}

impl Peers {
    /// Opens this session's socket and starts listing the others. Requests
    /// and listings arrive on the receiver; the notice says why other
    /// sessions cannot reach this one, if they cannot.
    pub fn start(
        inbox: Inbox,
        snapshot: SharedSnapshot,
    ) -> (Self, UnboundedReceiver<PeerEvent>, Option<String>) {
        let (sender, events) = mpsc::unbounded_channel();
        let watched = Arc::default();
        tokio::spawn(list_regularly(sender.clone(), Arc::clone(&watched)));
        let (server, notice) = match PeerServer::start(Arc::clone(&snapshot)) {
            Ok((server, requests)) => {
                tokio::spawn(forward_requests(requests, sender.clone()));
                (Some(server), None)
            }
            Err(error) => (
                None,
                Some(format!("Other sessions cannot reach this one: {error}")),
            ),
        };
        let peers = Self {
            _server: server,
            snapshot,
            sender,
            watched,
            inbox,
        };
        (peers, events, notice)
    }

    pub fn watch(&self, pid: Option<u32>) {
        *self.watched.lock().unwrap_or_else(PoisonError::into_inner) = pid;
    }

    /// Sends a request to another session in the background; how it went
    /// comes back as `Update::Done`, `done` when it worked.
    pub fn send(&self, pid: u32, request: PeerRequest, done: String) {
        let sender = self.sender.clone();
        tokio::spawn(async move {
            let outcome = match peers::send(pid, &request).await {
                Ok(Reply::Refused { error }) => format!("The session refused: {error}"),
                Ok(_) => done,
                Err(error) => error.to_string(),
            };
            // The interface may have closed meanwhile; then nobody needs this.
            let _ = sender.send(PeerEvent::Update(Update::Done(outcome)));
        });
    }

    /// Tells other sessions what this one is doing now.
    pub fn publish(&self, ui: &Ui) {
        let snapshot = PeerSnapshot {
            status: status_of(ui),
            transcript: ui.transcript.tail_text(TAIL_WIDTH, TAIL_LINES),
        };
        *self.snapshot.lock().unwrap_or_else(PoisonError::into_inner) = snapshot;
    }
}

/// Acts on a peer event: keeps the list current, answers a request.
pub fn on_event(peers: &Peers, ui: &mut Ui, event: PeerEvent) -> Reaction {
    match event {
        PeerEvent::Update(Update::Listed(others)) => ui.other_sessions = others,
        PeerEvent::Update(Update::Tail { pid, text }) => {
            if ui.watched_session == Some(pid) {
                ui.watched_tail = text;
            }
        }
        PeerEvent::Update(Update::Done(outcome)) => ui.flash(&outcome),
        PeerEvent::Request(request) => return on_request(peers, ui, request),
    }
    Reaction::Nothing
}

fn on_request(peers: &Peers, ui: &mut Ui, request: PeerRequest) -> Reaction {
    match request {
        PeerRequest::Message { from, text } => {
            peers
                .inbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(PeerMessage { from, text });
            if ui.working_since.is_some() {
                return Reaction::Nothing;
            }
            Reaction::Answer("(Another Prodip session sent a message; it follows.)".to_string())
        }
        PeerRequest::Answer { approval } => {
            if let Some(pending) = ui.permission.take() {
                let answer = match approval {
                    PeerApproval::Once => Approval::Once,
                    PeerApproval::Deny => Approval::Deny,
                };
                let _ = pending.reply.send(answer);
            }
            Reaction::Nothing
        }
        PeerRequest::Stop if ui.working_since.is_some() => Reaction::Stop,
        PeerRequest::Stop | PeerRequest::Status | PeerRequest::Tail => Reaction::Nothing,
    }
}

fn status_of(ui: &Ui) -> PeerStatus {
    let (state, detail) = if let Some(pending) = &ui.permission {
        let asks = format!(
            "asks: {}({})",
            pending.request.tool, pending.request.subject
        );
        (PeerState::Waiting, asks)
    } else if matches!(ui.window, Some(Window::Question(_))) {
        (PeerState::Waiting, "asks a question".to_string())
    } else if ui.working_since.is_some() {
        let detail = ui
            .transcript
            .last_call()
            .map_or("thinking".to_string(), |call| {
                format!("{}  {}", call.name, call_summary(&call.arguments))
            });
        (PeerState::Working, detail)
    } else {
        (PeerState::Idle, String::new())
    };
    PeerStatus {
        pid: 0,
        project: ui.folder.clone(),
        title: ui.title.clone().unwrap_or_default(),
        model: ui.model.clone(),
        provider: ui.config.provider.clone(),
        state,
        detail,
        cost_usd: ui.total_cost,
        started_ms: ui.started_ms,
        branch: ui.branch.clone().unwrap_or_default(),
    }
}

/// Lists the other sessions every few seconds, and reads the transcript of
/// the one the dashboard shows. A listing error is reported once, not
/// every time.
async fn list_regularly(sender: UnboundedSender<PeerEvent>, watched: Arc<Mutex<Option<u32>>>) {
    let mut ticks = tokio::time::interval(LIST_EVERY);
    let mut last_error = None;
    loop {
        ticks.tick().await;
        let own = std::process::id();
        let update = match peers::list().await {
            Ok(list) => Update::Listed(list.into_iter().filter(|peer| peer.pid != own).collect()),
            Err(error) if last_error.as_ref() != Some(&error.to_string()) => {
                last_error = Some(error.to_string());
                Update::Done(format!("Other sessions could not be listed: {error}"))
            }
            Err(_) => continue,
        };
        if sender.send(PeerEvent::Update(update)).is_err() {
            return;
        }
        let pid = *watched.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(pid) = pid
            && let Ok(Reply::Tail { text }) = peers::send(pid, &PeerRequest::Tail).await
            && sender
                .send(PeerEvent::Update(Update::Tail { pid, text }))
                .is_err()
        {
            return;
        }
    }
}

async fn forward_requests(
    mut requests: UnboundedReceiver<PeerRequest>,
    sender: UnboundedSender<PeerEvent>,
) {
    while let Some(request) = requests.recv().await {
        if sender.send(PeerEvent::Request(request)).is_err() {
            return;
        }
    }
}
