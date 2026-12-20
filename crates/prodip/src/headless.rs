//! `prodip "question"`: one run without the interface. The answer goes to
//! stdout so it can be piped; tool steps and notices go to stderr. Nothing
//! can be asked, so a call that needs permission is denied with a note.

use std::io::Write;

use prodip_core::agent::{Agent, Approval, Event, Outcome};
use prodip_core::message::Message;
use prodip_core::{Error, Result};
use tokio::sync::mpsc::UnboundedReceiver;

/// Runs one message and prints the answer.
///
/// # Errors
/// Fails when the run fails or ends without an answer.
pub async fn run(
    agent: &mut Agent,
    sender: &prodip_core::agent::Events,
    mut events: UnboundedReceiver<Event>,
    question: String,
) -> Result<()> {
    let run = agent.send(Message::user(question), sender);
    tokio::pin!(run);
    let outcome = loop {
        tokio::select! {
            outcome = &mut run => break outcome?,
            Some(event) = events.recv() => print_event(event),
        }
    };
    while let Ok(event) = events.try_recv() {
        print_event(event);
    }
    println!();
    match outcome {
        Outcome::Answered => Ok(()),
        other => Err(Error::new(format!(
            "the run ended without an answer: {other:?}"
        ))),
    }
}

fn print_event(event: Event) {
    match event {
        Event::Text(text) => {
            print!("{text}");
            let _ = std::io::stdout().flush();
        }
        Event::ToolStarted(call) => eprintln!("● {} {}", call.name, call.arguments),
        Event::ToolFinished { output, .. } if output.is_error => {
            let first_line = output.text.lines().find(|line| !line.trim().is_empty());
            eprintln!("  ⎿ {}", first_line.unwrap_or_default());
        }
        Event::PermissionNeeded { request, reply, .. } => {
            eprintln!(
                "denied (needs permission, which a headless run cannot ask for): {} {}",
                request.tool, request.subject
            );
            let _ = reply.send(Approval::Deny);
        }
        Event::Notice(text) => eprintln!("{text}"),
        Event::Compacted(_) => eprintln!("Compacted the conversation into a summary."),
        // A headless run has no one to answer; the tool tells the model so.
        Event::Question { reply, .. } => {
            let _ = reply.send(None);
        }
        Event::Subagent { event, .. } => print_event(*event),
        Event::SubagentStarted { name, task, .. } => eprintln!("◆ {name}: {task}"),
        Event::SubagentFinished {
            worktree: Some(worktree),
            ..
        } => eprintln!(
            "The subagent's changes wait on branch {} in {}; merge or delete it with git.",
            worktree.branch,
            worktree.path.display()
        ),
        Event::PeerMessage { from, text } => eprintln!("message from {from}: {text}"),
        Event::Reasoning(_)
        | Event::Usage(_)
        | Event::ToolFinished { .. }
        | Event::Title(_)
        | Event::Checkpoint { .. }
        | Event::SubagentFinished { .. } => {}
    }
}
