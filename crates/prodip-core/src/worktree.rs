//! Git worktrees for subagents that may edit files: each works on its own
//! branch in its own folder, so its changes reach the project only when the
//! user merges them.

use std::path::{Path, PathBuf};

use crate::{Context, Result, git};

/// A subagent's worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    /// The worktree's folder.
    pub path: PathBuf,
    /// Such as `agent/general-3fa9c1`.
    pub branch: String,
    /// The commit it started from.
    pub base: String,
    /// The top folder of the user's repository.
    pub repository: PathBuf,
}

/// Creates a worktree at `path` on a new `branch` from the repository's
/// `HEAD`. Returns it and the folder inside it that stands for
/// `project_dir`, which may be below the repository's top.
///
/// # Errors
/// Fails when `project_dir` is not in a repository with a commit, or git fails.
pub(crate) async fn create(
    project_dir: &Path,
    path: &Path,
    branch: &str,
) -> Result<(Worktree, PathBuf)> {
    let top = git::run(project_dir, &[], &["rev-parse", "--show-toplevel"]).await?;
    let prefix = git::run(project_dir, &[], &["rev-parse", "--show-prefix"]).await?;
    let base = git::run(project_dir, &[], &["rev-parse", "HEAD"]).await?;
    let repository = PathBuf::from(top.trim());
    let base = base.trim().to_string();
    let folder = path.to_string_lossy();
    git::run(
        &repository,
        &[],
        &["worktree", "add", "--quiet", "-b", branch, &folder, &base],
    )
    .await?;
    let worktree = Worktree {
        path: path.to_path_buf(),
        branch: branch.to_string(),
        base,
        repository,
    };
    // An empty prefix would leave a trailing slash on the path.
    let inside = match prefix.trim() {
        "" => path.to_path_buf(),
        prefix => path.join(prefix),
    };
    Ok((worktree, inside))
}

/// Everything the subagent changed since the worktree began, new files
/// included, as a patch.
///
/// # Errors
/// Fails when git fails.
pub async fn diff(worktree: &Worktree) -> Result<String> {
    git::run(&worktree.path, &[], &["add", "--all"]).await?;
    git::run(
        &worktree.path,
        &[],
        &["diff", "--cached", "--binary", &worktree.base],
    )
    .await
}

/// Applies the subagent's changes to the user's project as uncommitted
/// edits, then removes the worktree and its branch.
///
/// # Errors
/// Fails when the changes do not apply (the worktree is then kept) or git fails.
pub async fn merge(worktree: &Worktree) -> Result<()> {
    let patch = diff(worktree).await?;
    if !patch.is_empty() {
        let patch_file = PathBuf::from(format!("{}.patch", worktree.path.display()));
        std::fs::write(&patch_file, &patch).context(format!("writing {}", patch_file.display()))?;
        let applied = git::run(
            &worktree.repository,
            &[],
            &["apply", &patch_file.to_string_lossy()],
        )
        .await;
        std::fs::remove_file(&patch_file).ok();
        applied?;
    }
    discard(worktree).await
}

/// Removes the worktree and its branch, dropping the subagent's changes.
///
/// # Errors
/// Fails when git fails.
pub async fn discard(worktree: &Worktree) -> Result<()> {
    let folder = worktree.path.to_string_lossy();
    git::run(
        &worktree.repository,
        &[],
        &["worktree", "remove", "--force", &folder],
    )
    .await?;
    git::run(
        &worktree.repository,
        &[],
        &["branch", "-D", &worktree.branch],
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// A repository with one commit and its `src` folder as the project.
    async fn repository(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("prodip-worktree-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let repo = dir.join("repo");
        fs::create_dir_all(repo.join("src")).unwrap();
        git::init_test_repository(&repo).await;
        fs::write(repo.join("src/a.txt"), "one\n").unwrap();
        git::run(&repo, &[], &["add", "."]).await.unwrap();
        git::run(&repo, &[], &["commit", "--quiet", "-m", "start"])
            .await
            .unwrap();
        dir
    }

    #[tokio::test]
    async fn merged_changes_land_in_the_project_uncommitted() {
        let dir = repository("merge").await;
        let repo = dir.join("repo");
        let (worktree, project) =
            create(&repo.join("src"), &dir.join("wt"), "agent/general-abc123")
                .await
                .unwrap();
        assert_eq!(project, dir.join("wt/src"));
        fs::write(project.join("a.txt"), "two\n").unwrap();
        fs::write(project.join("b.txt"), "new\n").unwrap();
        let patch = diff(&worktree).await.unwrap();
        assert!(patch.contains("+two") && patch.contains("b.txt"), "{patch}");
        merge(&worktree).await.unwrap();
        assert_eq!(fs::read_to_string(repo.join("src/a.txt")).unwrap(), "two\n");
        assert!(repo.join("src/b.txt").exists());
        assert!(!worktree.path.exists());
        let branches = git::run(&repo, &[], &["branch", "--list", "agent/*"])
            .await
            .unwrap();
        assert!(branches.is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn discarded_changes_are_gone() {
        let dir = repository("discard").await;
        let repo = dir.join("repo");
        let (worktree, project) = create(&repo, &dir.join("wt"), "agent/x-1").await.unwrap();
        fs::write(project.join("src/a.txt"), "changed\n").unwrap();
        discard(&worktree).await.unwrap();
        assert_eq!(fs::read_to_string(repo.join("src/a.txt")).unwrap(), "one\n");
        assert!(!worktree.path.exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
