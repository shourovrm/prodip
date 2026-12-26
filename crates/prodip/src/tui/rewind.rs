//! `/undo` and `/rewind`: put the project's files back as they were before
//! a turn changed them, from the checkpoints the agent takes in its own git
//! store (the project's own repository is not touched).

use std::time::{Duration, SystemTime};

use prodip_core::checkpoints::Checkpoint;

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

pub async fn run(app: &App, ui: &mut Ui, job: Job) {
    let Some(checkpoints) = app.agent.checkpoints.as_ref() else {
        ui.transcript.push(Item::Notice(
            "Checkpoints are off, because this is your home folder or because of \
             git.checkpoints in /config, so there is nothing to restore."
                .to_string(),
        ));
        return;
    };
    let restored = match job {
        Job::Undo => checkpoints.undo().await,
        Job::Restore(id) => checkpoints.restore(&id).await,
        Job::List => {
            match checkpoints.list().await {
                Ok(list) => open_list(ui, list),
                Err(error) => ui.transcript.push(Item::Error(format!(
                    "could not list the checkpoints: {error}"
                ))),
            }
            return;
        }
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

fn open_list(ui: &mut Ui, list: Vec<Checkpoint>) {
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
