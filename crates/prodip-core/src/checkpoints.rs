//! Checkpoints: snapshots of the project taken before the first change of
//! each turn, so `/undo` can put the files back. They live in a hidden git
//! store, `<data_dir>/checkpoints/<project-key>/`, used with
//! `GIT_DIR=<store> GIT_WORK_TREE=<project>`, so the user's own repository
//! is never touched.
//!
//! Git reads `.gitignore` files from the work tree, which is the project,
//! so ignored files stay out of snapshots by themselves; the repository's
//! `.git/info/exclude` is copied into the store, and `.git` folders are
//! never added. Each checkpoint is a commit without parents under
//! `refs/checkpoints/<nanoseconds since 1970>`, so the refs sort by age and
//! pruning old ones is deleting their refs.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aws_lc_rs::digest::{SHA256, digest};

use crate::{Context, Error, Result, git, paths};

/// Checkpoints older than this go when the next one is taken.
pub(crate) const KEPT_FOR: Duration = Duration::from_hours(30 * 24);

const IDENTITY: [&str; 4] = [
    "-c",
    "user.name=Prodip",
    "-c",
    "user.email=prodip@localhost",
];

/// The checkpoint store of one project.
#[derive(Debug, Clone)]
pub struct Checkpoints {
    store: PathBuf,
    project_dir: PathBuf,
}

/// One snapshot, for `/checkpoints`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    /// The checkpoint's name in the store: when it was taken, in
    /// nanoseconds since 1970.
    pub id: String,
    /// Seconds since 1970.
    pub time_secs: u64,
    /// What came next, such as `before Edit: src/main.rs`.
    pub label: String,
    /// How many files changed between this checkpoint and the next one
    /// (or the project as it is now, for the newest).
    pub files_changed: usize,
}

impl Checkpoints {
    /// The store for `project_dir`; nothing is created until the first
    /// checkpoint.
    ///
    /// # Errors
    /// Fails when Prodip's data folder cannot be found.
    pub fn open(project_dir: &Path) -> Result<Self> {
        let store = paths::data_dir()?
            .join("checkpoints")
            .join(project_key(project_dir));
        Ok(Self::at(store, project_dir))
    }

    /// A store in a given folder, for tests.
    #[must_use]
    pub fn at(store: PathBuf, project_dir: &Path) -> Self {
        Self {
            store,
            project_dir: project_dir.to_path_buf(),
        }
    }

    /// Snapshots the project and returns the checkpoint's id. Checkpoints
    /// older than 30 days are pruned first.
    ///
    /// # Errors
    /// Fails when git is missing or a git command fails.
    pub async fn take(&self, label: &str) -> Result<String> {
        self.prepare_store().await?;
        self.prune_old().await?;
        let tree = self.snapshot_tree().await?;
        let mut args = IDENTITY.to_vec();
        args.extend(["commit-tree", tree.as_str(), "-m", label]);
        let commit = self.git(&args).await?.trim().to_string();
        let id = new_id();
        self.git(&["update-ref", &reference(&id), &commit]).await?;
        Ok(id)
    }

    /// The checkpoints, newest first.
    ///
    /// # Errors
    /// Fails when git is missing or a git command fails.
    pub async fn list(&self) -> Result<Vec<Checkpoint>> {
        if !self.store.exists() {
            return Ok(Vec::new());
        }
        let mut checkpoints = self.refs().await?;
        let mut newer = self.snapshot_tree().await?;
        for checkpoint in &mut checkpoints {
            let older = reference(&checkpoint.id);
            let changed = self
                .git(&["diff-tree", "-r", "--name-only", &older, &newer])
                .await?;
            checkpoint.files_changed = changed.lines().count();
            newer = older;
        }
        Ok(checkpoints)
    }

    /// Puts the project's files back as they were at checkpoint `id`:
    /// changed files are restored and files created since are removed.
    /// Ignored files are left alone. A "before restore" checkpoint is taken
    /// first, so the restore can be undone too.
    ///
    /// # Errors
    /// Fails when `id` is not a checkpoint or a git command fails.
    pub async fn restore(&self, id: &str) -> Result<()> {
        let known = self
            .refs()
            .await?
            .iter()
            .any(|checkpoint| checkpoint.id == id);
        if !known {
            return Err(Error::new(format!("there is no checkpoint {id}")));
        }
        self.take(&format!("before restoring {id}")).await?;
        let source = format!("--source={}", reference(id));
        self.git(&["restore", &source, "--staged", "--worktree", "--", ":/"])
            .await?;
        Ok(())
    }

    /// Restores the newest checkpoint, undoing what came after it. Undo
    /// again to undo the undo.
    ///
    /// # Errors
    /// Fails when there is no checkpoint or a git command fails.
    pub async fn undo(&self) -> Result<()> {
        let refs = if self.store.exists() {
            self.refs().await?
        } else {
            Vec::new()
        };
        let newest = refs
            .first()
            .context("there is no checkpoint to go back to")?;
        self.restore(&newest.id).await
    }

    /// The files, relative to the project, that differ between checkpoint
    /// `id` and the project now.
    ///
    /// # Errors
    /// Fails when a git command fails.
    pub async fn changed_since(&self, id: &str) -> Result<Vec<String>> {
        let now = self.snapshot_tree().await?;
        let changed = self
            .git(&["diff-tree", "-r", "--name-only", &reference(id), &now])
            .await?;
        Ok(changed.lines().map(String::from).collect())
    }

    /// The patch between checkpoint `id` and the project now.
    ///
    /// # Errors
    /// Fails when a git command fails.
    pub async fn diff_since(&self, id: &str) -> Result<String> {
        let now = self.snapshot_tree().await?;
        self.git(&["diff-tree", "-r", "-p", "--stat", &reference(id), &now])
            .await
    }

    /// The size of the files a snapshot of the project would hold.
    ///
    /// # Errors
    /// Fails when git is missing or a git command fails.
    pub async fn project_bytes(&self) -> Result<u64> {
        self.prepare_store().await?;
        let files = self
            .git(&[
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ])
            .await?;
        let mut bytes = 0;
        for file in files.split('\0').filter(|file| !file.is_empty()) {
            // A file deleted since the last snapshot is still listed.
            if let Ok(metadata) = std::fs::symlink_metadata(self.project_dir.join(file)) {
                bytes += metadata.len();
            }
        }
        Ok(bytes)
    }

    async fn prepare_store(&self) -> Result<()> {
        if !self.store.exists() {
            // git makes the store itself but not the folders above it, which
            // a fresh data folder does not have yet.
            std::fs::create_dir_all(&self.store)
                .context(format!("creating {}", self.store.display()))?;
            self.git(&["init", "--quiet"]).await?;
        }
        let exclude = self.project_dir.join(".git/info/exclude");
        if exclude.is_file() {
            let copy = self.store.join("info/exclude");
            std::fs::create_dir_all(self.store.join("info"))
                .and_then(|()| std::fs::copy(&exclude, &copy))
                .context(format!(
                    "copying {} into the checkpoints",
                    exclude.display()
                ))?;
        }
        Ok(())
    }

    /// Stages the whole project in the store's own index and returns the tree.
    async fn snapshot_tree(&self) -> Result<String> {
        self.git(&["add", "--all", "--", ":/"]).await?;
        Ok(self.git(&["write-tree"]).await?.trim().to_string())
    }

    /// The checkpoints, newest first, without their file counts.
    async fn refs(&self) -> Result<Vec<Checkpoint>> {
        let listing = self
            .git(&[
                "for-each-ref",
                "--sort=-refname",
                "--format=%(refname:lstrip=2)%09%(subject)",
                "refs/checkpoints/",
            ])
            .await?;
        let mut checkpoints = Vec::new();
        for line in listing.lines() {
            let (id, label) = line.split_once('\t').unwrap_or((line, ""));
            checkpoints.push(Checkpoint {
                id: id.to_string(),
                time_secs: time_of(id)?,
                label: label.to_string(),
                files_changed: 0,
            });
        }
        Ok(checkpoints)
    }

    async fn prune_old(&self) -> Result<()> {
        let cutoff = since_1970().saturating_sub(KEPT_FOR).as_secs();
        let mut pruned = false;
        for checkpoint in self.refs().await? {
            if checkpoint.time_secs < cutoff {
                self.git(&["update-ref", "-d", &reference(&checkpoint.id)])
                    .await?;
                pruned = true;
            }
        }
        if pruned {
            self.git(&["prune", "--expire=now"]).await?;
        }
        Ok(())
    }

    async fn git(&self, args: &[&str]) -> Result<String> {
        let env = [
            ("GIT_DIR", self.store.as_path()),
            ("GIT_WORK_TREE", self.project_dir.as_path()),
        ];
        git::run(&self.project_dir, &env, args).await
    }
}

/// A checkpoint's name: the time now, padded so names sort by age.
pub(crate) fn new_id() -> String {
    format!("{:020}", since_1970().as_nanos())
}

/// When checkpoint `id` was taken, in seconds since 1970.
pub(crate) fn time_of(id: &str) -> Result<u64> {
    let nanos: u128 = id
        .parse()
        .ok()
        .context(format!("an odd checkpoint name: {id}"))?;
    Ok(u64::try_from(nanos / 1_000_000_000).unwrap_or(u64::MAX))
}

fn reference(id: &str) -> String {
    format!("refs/checkpoints/{id}")
}

pub(crate) fn since_1970() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

/// A folder name that reads like the project's path and stays unique:
/// `/home/a/my app` gives `home-a-my-app-1b2c3d4e`.
pub(crate) fn project_key(project_dir: &Path) -> String {
    let path = project_dir.to_string_lossy();
    let readable: String = path
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '.' || character == '_' {
                character
            } else {
                '-'
            }
        })
        .collect();
    let hash = digest(&SHA256, path.as_bytes());
    let mut short = String::new();
    for byte in &hash.as_ref()[..4] {
        let _ = write!(short, "{byte:02x}");
    }
    format!("{}-{short}", readable.trim_matches('-'))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("prodip-checkpoints-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("project")).unwrap();
        dir
    }

    #[test]
    fn the_project_key_is_readable_and_unique() {
        let key = project_key(Path::new("/home/a/my app"));
        assert!(key.starts_with("home-a-my-app-"), "{key}");
        assert_ne!(key, project_key(Path::new("/home/a/my-app")));
    }

    #[tokio::test]
    async fn restore_brings_files_back_and_can_itself_be_undone() {
        let dir = temp("restore");
        let project = dir.join("project");
        fs::write(project.join(".gitignore"), "target/\n").unwrap();
        fs::write(project.join("a.txt"), "one").unwrap();
        fs::create_dir_all(project.join("target")).unwrap();
        fs::write(project.join("target/big"), "ignored").unwrap();
        let checkpoints = Checkpoints::at(dir.join("store"), &project);
        let first = checkpoints.take("before Edit: a.txt").await.unwrap();
        fs::write(project.join("a.txt"), "two").unwrap();
        fs::write(project.join("new.txt"), "new").unwrap();
        let listed = checkpoints.list().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].label, "before Edit: a.txt");
        assert_eq!(listed[0].files_changed, 2);
        let bytes = checkpoints.project_bytes().await.unwrap();
        assert_eq!(bytes, 7 + 1 + 3 + 3, "target/ is ignored");
        checkpoints.restore(&first).await.unwrap();
        assert_eq!(fs::read_to_string(project.join("a.txt")).unwrap(), "one");
        assert!(!project.join("new.txt").exists());
        assert!(project.join("target/big").exists());
        checkpoints.undo().await.unwrap();
        assert_eq!(fs::read_to_string(project.join("a.txt")).unwrap(), "two");
        assert!(project.join("new.txt").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn changes_since_a_checkpoint_are_listed() {
        let dir = temp("changes");
        let project = dir.join("project");
        fs::write(project.join("a.txt"), "one").unwrap();
        let checkpoints = Checkpoints::at(dir.join("data/checkpoints/store"), &project);
        assert!(checkpoints.undo().await.is_err());
        let id = checkpoints.take("before Bash: make").await.unwrap();
        fs::write(project.join("b.txt"), "two").unwrap();
        assert_eq!(checkpoints.changed_since(&id).await.unwrap(), ["b.txt"]);
        assert!(checkpoints.diff_since(&id).await.unwrap().contains("+two"));
        assert!(checkpoints.restore("0000").await.is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
