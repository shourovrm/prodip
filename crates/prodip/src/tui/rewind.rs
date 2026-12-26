//! `/undo` and `/rewind`: put the project's files back as they were before
//! a turn changed them, from the checkpoints the agent takes.

use std::time::{Duration, SystemTime};

use prodip_core::checkpoints::Checkpoint;
use prodip_core::undo::Undo;

use super::App;
use super::picker::{Picker, PickerItem};
use super::slash::age;
use super::transcript::Item;
use super::view::{Purpose, Ui, Window};

pub enum Job {
    /// Back to before the latest checkpoint.
    Undo,
    /// A list of checkpoints to choose from.
    List,
    Restore(String),
}

pub async fn run(app: &mut App, ui: &mut Ui, job: Job) {
    let undo = &mut app.agent.undo;
    if matches!(undo, Undo::Off) {
        ui.transcript.push(Item::Notice(
            "Checkpoints are off (git.checkpoints in /config), so there is nothing to restore."
                .to_string(),
        ));
        return;
    }
    match undo.decide(&app.agent.context.project_dir).await {
        Ok(Some(notice)) => ui.transcript.push(Item::Notice(notice)),
        Ok(None) => {}
        Err(error) => {
            let message = format!("could not open the checkpoints: {error}");
            ui.transcript.push(Item::Error(message));
            return;
        }
    }
    let restored = match job {
        Job::Undo => undo.undo().await,
        Job::Restore(id) => undo.restore(&id).await,
        Job::List => return open_list(ui, undo.list().await),
    };
    let item = match restored {
        Ok(()) => Item::Notice(
            "Restored the files. The state before this is a checkpoint too, so /undo \
             reverses it."
                .to_string(),
        ),
        Err(error) => Item::Error(format!("could not restore the files: {error}")),
    };
    ui.transcript.push(item);
}

fn open_list(ui: &mut Ui, listed: prodip_core::Result<Vec<Checkpoint>>) {
    let list = match listed {
        Ok(list) => list,
        Err(error) => {
            let message = format!("could not list the checkpoints: {error}");
            ui.transcript.push(Item::Error(message));
            return;
        }
    };
    if list.is_empty() {
        ui.flash("No checkpoints yet: one is taken before a turn's first change");
        return;
    }
    let items = list
        .into_iter()
        .map(|checkpoint| {
            let taken = SystemTime::UNIX_EPOCH + Duration::from_secs(checkpoint.time_secs);
            PickerItem {
                key: checkpoint.id,
                detail: format!(
                    "{} · {} files changed since",
                    age(taken),
                    checkpoint.files_changed
                ),
                label: checkpoint.label,
            }
        })
        .collect();
    ui.window = Some(Window::Picker(
        Picker::single("Rewind the files to before", items),
        Purpose::Rewind,
    ));
}
