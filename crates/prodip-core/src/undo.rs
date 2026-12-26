//! Which kind of undo a project folder gets: snapshots of the whole folder
//! (`checkpoints.rs`), or in the home folder and very large ones copies of
//! the files the edit tools change (`edit_history.rs`).

use std::path::Path;

use crate::checkpoints::{Checkpoint, Checkpoints};
use crate::config::GitConfig;
use crate::edit_history::EditHistory;
use crate::{Error, Result};

/// A larger project is not snapshotted: the first one would take minutes
/// and fill the disk.
const LARGEST_SNAPSHOT_BYTES: u64 = 500_000_000;

pub enum Undo {
    /// Turned off in the config, for a subagent, or after an error.
    Off,
    /// Not needed yet. Choosing measures the folder, so it waits for the
    /// first change instead of slowing the start.
    Undecided,
    Project(Checkpoints),
    Edits(EditHistory),
}

impl Undo {
    /// Auto-commit needs checkpoints to know what a turn changed.
    #[must_use]
    pub fn from_config(config: &GitConfig) -> Self {
        if config.checkpoints || config.auto_commit {
            Self::Undecided
        } else {
            Self::Off
        }
    }

    /// Chooses the kind for `project_dir` if that is still open. Returns
    /// what the user should know when only edits are covered.
    ///
    /// # Errors
    /// Fails when the folder cannot be measured.
    pub async fn decide(&mut self, project_dir: &Path) -> Result<Option<String>> {
        if !matches!(self, Self::Undecided) {
            return Ok(None);
        }
        let is_home = std::env::home_dir().is_some_and(|home| home.starts_with(project_dir));
        let checkpoints = Checkpoints::open(project_dir)?;
        if !is_home && checkpoints.project_bytes().await? <= LARGEST_SNAPSHOT_BYTES {
            *self = Self::Project(checkpoints);
            return Ok(None);
        }
        *self = Self::Edits(EditHistory::open(project_dir)?);
        let reason = if is_home {
            "This is your home folder"
        } else {
            "This folder is over 500 MB"
        };
        Ok(Some(format!(
            "{reason}, so /undo covers only files changed with the edit tools, \
             not by shell commands, and auto-commit is off."
        )))
    }

    /// The checkpoints, newest first.
    ///
    /// # Errors
    /// Fails when they cannot be read.
    pub async fn list(&self) -> Result<Vec<Checkpoint>> {
        match self {
            Self::Off | Self::Undecided => Ok(Vec::new()),
            Self::Project(checkpoints) => checkpoints.list().await,
            Self::Edits(history) => history.list(),
        }
    }

    /// Puts the files back as they were at checkpoint `id`.
    ///
    /// # Errors
    /// Fails when `id` is not a checkpoint or a file cannot be restored.
    pub async fn restore(&self, id: &str) -> Result<()> {
        match self {
            Self::Off | Self::Undecided => Err(Error::new("checkpoints are off")),
            Self::Project(checkpoints) => checkpoints.restore(id).await,
            Self::Edits(history) => history.restore(id),
        }
    }

    /// Restores the newest checkpoint; undo again to undo the undo.
    ///
    /// # Errors
    /// Fails when there is no checkpoint or a file cannot be restored.
    pub async fn undo(&self) -> Result<()> {
        match self {
            Self::Off | Self::Undecided => Err(Error::new("checkpoints are off")),
            Self::Project(checkpoints) => checkpoints.undo().await,
            Self::Edits(history) => history.undo(),
        }
    }
}
