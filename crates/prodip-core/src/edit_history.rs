//! Undo for folders too large to snapshot: before an edit tool changes a
//! file, that file alone is copied. Changes made by shell commands are not
//! seen. `checkpoints.rs` covers every other folder, whole.
//!
//! Each checkpoint is a folder `<store>/<nanoseconds since 1970>/` with the
//! copies and a `checkpoint.json` that says which file each one is.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::checkpoints::{Checkpoint, KEPT_FOR, new_id, project_key, since_1970, time_of};
use crate::{Context, Error, Result, paths};

const RECORD: &str = "checkpoint.json";

#[derive(Debug, Clone)]
pub struct EditHistory {
    store: PathBuf,
}

/// The files of one checkpoint as they were before its turn edited them.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Record {
    label: String,
    /// Each file with the name of its copy, or None when it did not exist.
    files: BTreeMap<PathBuf, Option<String>>,
}

impl EditHistory {
    /// The history of `project_dir`; nothing is created until the first edit.
    ///
    /// # Errors
    /// Fails when Prodip's data folder cannot be found.
    pub fn open(project_dir: &Path) -> Result<Self> {
        let name = format!("{}-edits", project_key(project_dir));
        Ok(Self::at(paths::data_dir()?.join("checkpoints").join(name)))
    }

    /// A history in a given folder, for tests.
    #[must_use]
    pub fn at(store: PathBuf) -> Self {
        Self { store }
    }

    /// Starts a checkpoint without files and returns its id. Checkpoints
    /// older than 30 days are removed first.
    ///
    /// # Errors
    /// Fails when the store cannot be written.
    pub fn start(&self, label: &str) -> Result<String> {
        self.prune_old()?;
        let id = new_id();
        let folder = self.store.join(&id);
        fs::create_dir_all(&folder).context(format!("creating {}", folder.display()))?;
        let record = Record {
            label: label.to_string(),
            ..Record::default()
        };
        self.write_record(&id, &record)?;
        Ok(id)
    }

    /// Keeps `file` as it is now in checkpoint `id`, unless the checkpoint
    /// has it already.
    ///
    /// # Errors
    /// Fails when the file cannot be copied.
    pub fn save(&self, id: &str, file: &Path) -> Result<()> {
        let mut record = self.read_record(id)?;
        if record.files.contains_key(file) {
            return Ok(());
        }
        let name = record.files.len().to_string();
        let copy = match fs::copy(file, self.store.join(id).join(&name)) {
            Ok(_) => Some(name),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error).context(format!("copying {}", file.display())),
        };
        record.files.insert(file.to_path_buf(), copy);
        self.write_record(id, &record)
    }

    /// The checkpoints, newest first, each with how many files it holds.
    ///
    /// # Errors
    /// Fails when the store cannot be read.
    pub fn list(&self) -> Result<Vec<Checkpoint>> {
        let mut checkpoints = Vec::new();
        for id in self.ids()?.into_iter().rev() {
            let record = self.read_record(&id)?;
            checkpoints.push(Checkpoint {
                time_secs: time_of(&id)?,
                id,
                label: record.label,
                files_changed: record.files.len(),
            });
        }
        Ok(checkpoints)
    }

    /// Puts every file edited since checkpoint `id` back as it was then.
    /// The files as they are now become a checkpoint first, so the restore
    /// can be undone too.
    ///
    /// # Errors
    /// Fails when `id` is not a checkpoint or a file cannot be written.
    pub fn restore(&self, id: &str) -> Result<()> {
        let ids = self.ids()?;
        let from = ids
            .iter()
            .position(|known| known == id)
            .context(format!("there is no checkpoint {id}"))?;
        // The first copy made since then is the file as it was then.
        let mut copies: BTreeMap<PathBuf, Option<PathBuf>> = BTreeMap::new();
        for later in &ids[from..] {
            for (file, name) in self.read_record(later)?.files {
                let copy = name.map(|name| self.store.join(later).join(name));
                copies.entry(file).or_insert(copy);
            }
        }
        let before = self.start(&format!("before restoring {id}"))?;
        for file in copies.keys() {
            self.save(&before, file)?;
        }
        for (file, copy) in &copies {
            put_back(file, copy.as_deref())?;
        }
        Ok(())
    }

    /// Restores the newest checkpoint; undo again to undo the undo.
    ///
    /// # Errors
    /// Fails when there is no checkpoint or a file cannot be written.
    pub fn undo(&self) -> Result<()> {
        let ids = self.ids()?;
        let newest = ids.last().context("there is no checkpoint to go back to")?;
        self.restore(newest)
    }

    /// The checkpoints' ids, oldest first.
    fn ids(&self) -> Result<Vec<String>> {
        if !self.store.exists() {
            return Ok(Vec::new());
        }
        let mut ids = Vec::new();
        for entry in fs::read_dir(&self.store).context("reading the checkpoints")? {
            ids.push(entry?.file_name().to_string_lossy().into_owned());
        }
        ids.sort();
        Ok(ids)
    }

    fn prune_old(&self) -> Result<()> {
        let cutoff = since_1970().saturating_sub(KEPT_FOR).as_secs();
        for id in self.ids()? {
            if time_of(&id)? < cutoff {
                fs::remove_dir_all(self.store.join(&id))
                    .context(format!("removing the old checkpoint {id}"))?;
            }
        }
        Ok(())
    }

    fn read_record(&self, id: &str) -> Result<Record> {
        let path = self.store.join(id).join(RECORD);
        let text = fs::read_to_string(&path).context(format!("reading {}", path.display()))?;
        serde_json::from_str(&text).context(format!("parsing {}", path.display()))
    }

    fn write_record(&self, id: &str, record: &Record) -> Result<()> {
        let path = self.store.join(id).join(RECORD);
        let text = serde_json::to_string(record)?;
        fs::write(&path, text).context(format!("writing {}", path.display()))
    }
}

/// Makes `file` what `copy` holds, or removes it when it had no copy
/// because it did not exist.
fn put_back(file: &Path, copy: Option<&Path>) -> Result<()> {
    let Some(copy) = copy else {
        return match fs::remove_file(file) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                Err(error).context(format!("removing {}", file.display()))
            }
            _ => Ok(()),
        };
    };
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder).context(format!("creating {}", folder.display()))?;
    }
    fs::copy(copy, file)
        .map(|_| ())
        .map_err(Error::from)
        .context(format!("restoring {}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> (PathBuf, EditHistory) {
        let dir = std::env::temp_dir().join(format!("prodip-edits-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let history = EditHistory::at(dir.join("store"));
        (dir, history)
    }

    #[test]
    fn a_restore_brings_back_every_file_edited_since_and_can_be_undone() {
        let (dir, history) = temp("restore");
        let (first, second, new) = (dir.join("a"), dir.join("b"), dir.join("new"));
        fs::write(&first, "a1").unwrap();
        fs::write(&second, "b1").unwrap();
        let turn_one = history.start("one").unwrap();
        history.save(&turn_one, &first).unwrap();
        fs::write(&first, "a2").unwrap();
        // A second edit in the same turn must not replace the first copy.
        history.save(&turn_one, &first).unwrap();
        let turn_two = history.start("two").unwrap();
        for file in [&first, &second, &new] {
            history.save(&turn_two, file).unwrap();
            fs::write(file, "changed").unwrap();
        }

        history.restore(&turn_one).unwrap();
        assert_eq!(fs::read_to_string(&first).unwrap(), "a1");
        assert_eq!(fs::read_to_string(&second).unwrap(), "b1");
        assert!(!new.exists());

        history.undo().unwrap();
        for file in [&first, &second, &new] {
            assert_eq!(fs::read_to_string(file).unwrap(), "changed");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_no_edit_tool_touched_is_left_alone() {
        let (dir, history) = temp("untouched");
        let (edited, other) = (dir.join("edited"), dir.join("other"));
        fs::write(&edited, "old").unwrap();
        fs::write(&other, "mine").unwrap();
        assert!(history.undo().is_err());
        let turn = history.start("edit").unwrap();
        history.save(&turn, &edited).unwrap();
        fs::write(&edited, "new").unwrap();
        fs::write(&other, "still mine").unwrap();
        history.undo().unwrap();
        assert_eq!(fs::read_to_string(&edited).unwrap(), "old");
        assert_eq!(fs::read_to_string(&other).unwrap(), "still mine");
        assert_eq!(history.list().unwrap().len(), 2);
        fs::remove_dir_all(&dir).unwrap();
    }
}
