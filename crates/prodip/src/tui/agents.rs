//! Subagents on screen: a block in the conversation for each, the count in
//! the status bar, the `/agents` dashboard (Ctrl+A) with each one's live
//! transcript, and the choice to merge or discard what one changed in its
//! git worktree.

use prodip_core::agent::Event;
use prodip_core::message::ToolCall;
use prodip_core::worktree::{self, Worktree};

use super::diff;
use super::transcript::{Item, Transcript, call_summary};
use super::view::{Ui, Window};

/// What to do with a subagent's changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// Apply them to the project's files, uncommitted.
    Merge,
    /// Delete the worktree and its branch.
    Discard,
}

/// One subagent of this session, running or finished.
pub struct Subagent {
    pub id: String,
    pub name: String,
    pub task: String,
    pub model: String,
    pub transcript: Transcript,
    pub steps: usize,
    pub cost: f64,
    pub finished: bool,
}

impl Subagent {
    pub fn new(id: String, name: String, task: String, model: String) -> Self {
        Self {
            id,
            name,
            task,
            model,
            transcript: Transcript::default(),
            steps: 0,
            cost: 0.0,
            finished: false,
        }
    }

    /// `3 steps · bash  cargo test`, or `done · 5 steps · $0.01`.
    fn status(&self, last_step: Option<&ToolCall>) -> String {
        let steps = match self.steps {
            1 => "1 step".to_string(),
            count => format!("{count} steps"),
        };
        if self.finished {
            return format!("done · {steps} · ${:.2}", self.cost);
        }
        match last_step {
            Some(call) => format!("{steps} · {}  {}", call.name, call_summary(&call.arguments)),
            None => format!("{steps} · starting"),
        }
    }
}

pub fn started(ui: &mut Ui, subagent: Subagent) {
    ui.transcript.push(Item::Subagent {
        id: subagent.id.clone(),
        name: subagent.name.clone(),
        task: subagent.task.clone(),
        status: "starting".to_string(),
    });
    ui.subagents.push(subagent);
}

/// Puts one event of a subagent in its own transcript. Permission requests
/// and questions are not handled here: the caller shows them as the main
/// agent's.
pub fn on_event(ui: &mut Ui, id: &str, event: Event) {
    let Some(subagent) = ui.subagents.iter_mut().find(|subagent| subagent.id == id) else {
        return;
    };
    let mut last_step = None;
    match event {
        Event::Text(text) => subagent.transcript.add_text(&text),
        Event::Reasoning(text) => subagent.transcript.add_thinking(&text),
        Event::ToolStarted(call) => {
            subagent.steps += 1;
            last_step = Some(call.clone());
            subagent.transcript.push(Item::Tool { call, output: None });
        }
        Event::ToolFinished { call_id, output } => {
            subagent.transcript.finish_tool(&call_id, output);
        }
        Event::Usage(usage) => {
            subagent.cost += usage.cost;
            ui.total_cost += usage.cost;
        }
        Event::Notice(text) => subagent.transcript.push(Item::Notice(text)),
        _ => {}
    }
    if last_step.is_some() {
        let status = subagent.status(last_step.as_ref());
        ui.transcript.set_subagent_status(id, status);
    }
}

/// Marks the subagent done; changes it left in a worktree wait for the
/// user's choice once the run ends.
pub fn finished(ui: &mut Ui, id: &str, worktree: Option<Worktree>) {
    let Some(subagent) = ui.subagents.iter_mut().find(|subagent| subagent.id == id) else {
        return;
    };
    subagent.finished = true;
    let status = subagent.status(None);
    ui.transcript.set_subagent_status(id, status);
    ui.worktrees.extend(worktree);
}

/// How many subagents are still running, for the status bar.
pub fn running(ui: &Ui) -> usize {
    ui.subagents
        .iter()
        .filter(|subagent| !subagent.finished)
        .count()
}

/// Shows the changes of the next worktree that waits and asks what to do.
pub async fn review_next(ui: &mut Ui) {
    let Some(worktree) = ui.worktrees.first().cloned() else {
        return;
    };
    match worktree::diff(&worktree).await {
        Ok(patch) => {
            let lines = diff::patch_lines(&patch, usize::from(ui.size.0));
            ui.window = Some(Window::Worktree {
                worktree,
                lines,
                scroll: 0,
            });
        }
        Err(error) => {
            ui.worktrees.remove(0);
            ui.transcript.push(Item::Error(format!(
                "could not read the changes on {}: {error}",
                worktree.branch
            )));
        }
    }
}

/// Merges or discards one worktree, then shows the next that waits.
pub async fn decide(ui: &mut Ui, worktree: Worktree, choice: Choice) {
    ui.worktrees.retain(|waiting| *waiting != worktree);
    let done = match choice {
        Choice::Merge => worktree::merge(&worktree).await.map(|()| {
            format!(
                "Merged the changes from {} into your files, uncommitted.",
                worktree.branch
            )
        }),
        Choice::Discard => worktree::discard(&worktree)
            .await
            .map(|()| format!("Discarded the changes on {}.", worktree.branch)),
    };
    let item = match done {
        Ok(text) => Item::Notice(text),
        Err(error) => Item::Error(format!("could not finish {}: {error}", worktree.branch)),
    };
    ui.transcript.push(item);
    review_next(ui).await;
}

/// Esc on the changes: the branch stays for the user to handle with git.
pub fn keep(ui: &mut Ui, worktree: &Worktree) {
    ui.worktrees.retain(|waiting| waiting != worktree);
    ui.transcript.push(Item::Notice(format!(
        "Kept the changes on branch {} in {}; merge or delete it with git.",
        worktree.branch,
        worktree.path.display()
    )));
}
