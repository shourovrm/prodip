//! Installing, updating and removing plugins with the `git` command
//! (decision D-009). `plugins.lock` records where each plugin came from and
//! which commit is installed.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use super::{commands, hooks, mcp, read_disabled, skills, subfolders};
use crate::{Context, Error, Result};

/// A cloned plugin waiting for the user's yes. Dropping it without
/// [`Staged::install`] deletes the clone.
#[derive(Debug)]
pub struct Staged {
    pub summary: PluginSummary,
    url: String,
    staging_dir: PathBuf,
    plugins_dir: PathBuf,
}

/// What a plugin would add, shown before it is installed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PluginSummary {
    pub name: String,
    pub skills: Vec<String>,
    pub commands: Vec<String>,
    pub hook_events: Vec<String>,
    pub mcp_servers: Vec<String>,
}

/// One installed plugin. `url` and `commit` are `None` for a plugin that was
/// copied in by hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub name: String,
    pub url: Option<String>,
    pub commit: Option<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Lock {
    #[serde(default)]
    plugins: BTreeMap<String, LockEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LockEntry {
    url: String,
    commit: String,
}

/// Clones `git_url` into a hidden staging folder and reads what it holds.
///
/// # Errors
/// Fails when the name taken from the URL is unusable, the plugin is
/// already installed, or git or reading the clone fails.
pub fn stage(plugins_dir: &Path, git_url: &str) -> Result<Staged> {
    let name = name_from_url(git_url)?;
    if plugins_dir.join(&name).exists() {
        return Err(Error::new(format!(
            "plugin {name} is already installed; update it instead"
        )));
    }
    let staging_dir = plugins_dir.join(format!(".staging-{name}"));
    if staging_dir.exists() {
        fs::remove_dir_all(&staging_dir).context(format!("removing {}", staging_dir.display()))?;
    }
    fs::create_dir_all(plugins_dir).context(format!("creating {}", plugins_dir.display()))?;
    // Built before the clone, so a failure below still deletes the folder.
    let mut staged = Staged {
        summary: PluginSummary::default(),
        url: git_url.to_string(),
        staging_dir,
        plugins_dir: plugins_dir.to_path_buf(),
    };
    let target = staged.staging_dir.to_string_lossy().into_owned();
    git(plugins_dir, &["clone", "--quiet", git_url, &target])?;
    staged.summary = summarize(&staged.staging_dir, name)?;
    Ok(staged)
}

impl Staged {
    /// Moves the clone into place and records it in the lock file.
    ///
    /// # Errors
    /// Fails when the move, git or the lock file fails.
    pub fn install(self) -> Result<String> {
        let name = self.summary.name.clone();
        let commit = git(&self.staging_dir, &["rev-parse", "HEAD"])?;
        let target = self.plugins_dir.join(&name);
        fs::rename(&self.staging_dir, &target)
            .context(format!("moving the plugin to {}", target.display()))?;
        let mut lock = read_lock(&self.plugins_dir)?;
        lock.plugins.insert(
            name.clone(),
            LockEntry {
                url: self.url.clone(),
                commit: commit.clone(),
            },
        );
        write_lock(&self.plugins_dir, &lock)?;
        Ok(format!("installed {name} at {}", short(&commit)))
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        // Nothing can be reported from a drop; a leftover folder is hidden
        // and replaced by the next stage of the same plugin.
        if self.staging_dir.exists() {
            let _ = fs::remove_dir_all(&self.staging_dir);
        }
    }
}

/// Pulls one plugin, or every plugin in the lock file, fast-forward only.
/// Returns one line per plugin: `name: old..new` or `name: up to date`.
///
/// # Errors
/// Fails when the plugin is not in the lock file or git fails.
pub fn update(plugins_dir: &Path, name: Option<&str>) -> Result<Vec<String>> {
    let mut lock = read_lock(plugins_dir)?;
    let names: Vec<String> = match name {
        Some(name) if lock.plugins.contains_key(name) => vec![name.to_string()],
        Some(name) => {
            return Err(Error::new(format!(
                "plugin {name} was not installed with git"
            )));
        }
        None => lock.plugins.keys().cloned().collect(),
    };
    let mut lines = Vec::new();
    for name in names {
        let dir = plugins_dir.join(&name);
        let old = git(&dir, &["rev-parse", "HEAD"])?;
        git(&dir, &["pull", "--quiet", "--ff-only"])?;
        let new = git(&dir, &["rev-parse", "HEAD"])?;
        if old == new {
            lines.push(format!("{name}: up to date"));
            continue;
        }
        lines.push(format!("{name}: {}..{}", short(&old), short(&new)));
        if let Some(entry) = lock.plugins.get_mut(&name) {
            entry.commit = new;
        }
    }
    write_lock(plugins_dir, &lock)?;
    Ok(lines)
}

/// Deletes the plugin's folder and its lock entry.
///
/// # Errors
/// Fails when the plugin does not exist or cannot be removed.
pub fn remove(plugins_dir: &Path, name: &str) -> Result<()> {
    let dir = plugins_dir.join(name);
    if name.starts_with('.') || name.contains('/') || !dir.is_dir() {
        return Err(Error::new(format!("no plugin named {name}")));
    }
    fs::remove_dir_all(&dir).context(format!("removing {}", dir.display()))?;
    let mut lock = read_lock(plugins_dir)?;
    if lock.plugins.remove(name).is_some() {
        write_lock(plugins_dir, &lock)?;
    }
    Ok(())
}

/// Adds the name to, or removes it from, `<plugins_dir>/disabled`.
///
/// # Errors
/// Fails when the list cannot be read or written.
pub fn set_enabled(plugins_dir: &Path, name: &str, enabled: bool) -> Result<()> {
    let mut disabled = read_disabled(plugins_dir)?;
    if enabled {
        disabled.remove(name);
    } else {
        disabled.insert(name.to_string());
    }
    let mut text = String::new();
    for name in disabled {
        text.push_str(&name);
        text.push('\n');
    }
    fs::create_dir_all(plugins_dir).context(format!("creating {}", plugins_dir.display()))?;
    let path = plugins_dir.join("disabled");
    fs::write(&path, text).context(format!("writing {}", path.display()))
}

/// Every plugin folder in `plugins_dir` with its lock entry.
///
/// # Errors
/// Fails when the folder, the lock file or the disabled list cannot be read.
pub fn list(plugins_dir: &Path) -> Result<Vec<Installed>> {
    let lock = read_lock(plugins_dir)?;
    let disabled = read_disabled(plugins_dir)?;
    let mut installed = Vec::new();
    for dir in subfolders(plugins_dir)? {
        let name = dir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let entry = lock.plugins.get(&name);
        installed.push(Installed {
            url: entry.map(|entry| entry.url.clone()),
            commit: entry.map(|entry| entry.commit.clone()),
            enabled: !disabled.contains(&name),
            name,
        });
    }
    Ok(installed)
}

fn summarize(dir: &Path, name: String) -> Result<PluginSummary> {
    let skills = skills::discover(&[dir.join("skills")])?;
    let commands = commands::discover(&[dir.join("commands")])?;
    Ok(PluginSummary {
        name,
        skills: skills.into_iter().map(|skill| skill.name).collect(),
        commands: commands.into_iter().map(|command| command.name).collect(),
        hook_events: hooks::read_hooks_file(dir)?.into_keys().collect(),
        mcp_servers: mcp::read_mcp_file(dir)?.into_keys().collect(),
    })
}

/// `https://github.com/me/prodip-web.git` gives `prodip-web`. The name
/// becomes a folder, so only plain characters are accepted.
fn name_from_url(git_url: &str) -> Result<String> {
    let last = git_url
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()
        .unwrap_or_default();
    let name = last.strip_suffix(".git").unwrap_or(last);
    let plain = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.');
    if name.is_empty() || name.starts_with('.') || !plain {
        return Err(Error::new(format!(
            "cannot take a plugin name from {git_url}"
        )));
    }
    Ok(name.to_string())
}

fn short(commit: &str) -> &str {
    &commit[..commit.len().min(7)]
}

fn read_lock(plugins_dir: &Path) -> Result<Lock> {
    let path = plugins_dir.join("plugins.lock");
    if !path.exists() {
        return Ok(Lock::default());
    }
    let text = fs::read_to_string(&path).context(format!("reading {}", path.display()))?;
    toml::from_str(&text).context(format!("parsing {}", path.display()))
}

fn write_lock(plugins_dir: &Path, lock: &Lock) -> Result<()> {
    let path = plugins_dir.join("plugins.lock");
    let text = toml::to_string(lock)
        .map_err(|error| Error::new(format!("encoding the lock file: {error}")))?;
    fs::write(&path, text).context(format!("writing {}", path.display()))
}

/// Runs git in `dir` and returns its trimmed output.
fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .context("running git (is it installed?)")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::new(format!(
            "git {}: {}",
            args.join(" "),
            stderr.trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::temp_dir;

    fn commit_file(work: &Path, file: &str, text: &str) {
        let path = work.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
        git(work, &["add", "."]).unwrap();
        git(
            work,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "--quiet",
                "-m",
                file,
            ],
        )
        .unwrap();
    }

    /// A bare repository `web.git` with one plugin commit, and a working copy to push more.
    fn plugin_repository(root: &Path) -> (String, PathBuf) {
        let bare = root.join("web.git");
        let work = root.join("work");
        git(
            root,
            &[
                "init",
                "--quiet",
                "--bare",
                "-b",
                "main",
                &bare.to_string_lossy(),
            ],
        )
        .unwrap();
        git(
            root,
            &[
                "clone",
                "--quiet",
                &bare.to_string_lossy(),
                &work.to_string_lossy(),
            ],
        )
        .unwrap();
        git(&work, &["checkout", "--quiet", "-b", "main"]).unwrap();
        commit_file(
            &work,
            "skills/search/SKILL.md",
            "---\nname: search\ndescription: Finds things\n---\n",
        );
        commit_file(&work, "commands/find.md", "Find $ARGUMENTS\n");
        commit_file(&work, "hooks/hooks.toml", "before-tool = [\"./check\"]\n");
        commit_file(&work, "mcp.toml", "[index]\ncommand = \"index-server\"\n");
        git(&work, &["push", "--quiet", "origin", "main"]).unwrap();
        (bare.to_string_lossy().into_owned(), work)
    }

    #[test]
    fn a_staged_plugin_is_summarised_then_installed_or_dropped() {
        let root = temp_dir("manage-stage");
        let (url, _) = plugin_repository(&root);
        let plugins = root.join("plugins");

        let staged = stage(&plugins, &url).unwrap();
        assert_eq!(
            staged.summary,
            PluginSummary {
                name: "web".into(),
                skills: vec!["search".into()],
                commands: vec!["find".into()],
                hook_events: vec!["before-tool".into()],
                mcp_servers: vec!["index".into()],
            }
        );
        drop(staged);
        assert!(!plugins.join(".staging-web").exists());

        let message = stage(&plugins, &url).unwrap().install().unwrap();
        assert!(message.starts_with("installed web at "), "{message}");
        assert!(stage(&plugins, &url).is_err());
        assert_eq!(update(&plugins, None).unwrap(), ["web: up to date"]);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_installed_plugin_updates_disables_and_goes() {
        let root = temp_dir("manage-update");
        let (url, work) = plugin_repository(&root);
        let plugins = root.join("plugins");
        stage(&plugins, &url).unwrap().install().unwrap();

        commit_file(&work, "commands/more.md", "More\n");
        git(&work, &["push", "--quiet", "origin", "main"]).unwrap();
        let lines = update(&plugins, Some("web")).unwrap();
        assert!(
            lines[0].starts_with("web: ") && lines[0].contains(".."),
            "{lines:?}"
        );
        assert!(plugins.join("web/commands/more.md").exists());

        set_enabled(&plugins, "web", false).unwrap();
        let listed = list(&plugins).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            (listed[0].url.as_deref(), listed[0].enabled),
            (Some(url.as_str()), false)
        );
        let new_commit = git(&plugins.join("web"), &["rev-parse", "HEAD"]).unwrap();
        assert_eq!(listed[0].commit.as_deref(), Some(new_commit.as_str()));
        set_enabled(&plugins, "web", true).unwrap();
        assert!(list(&plugins).unwrap()[0].enabled);

        remove(&plugins, "web").unwrap();
        assert!(list(&plugins).unwrap().is_empty());
        assert!(remove(&plugins, "web").is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn names_come_from_the_url() {
        assert_eq!(
            name_from_url("https://github.com/me/prodip-web.git").unwrap(),
            "prodip-web"
        );
        assert_eq!(name_from_url("git@github.com:me/tools").unwrap(), "tools");
        assert!(name_from_url("https://example.com/my plugin").is_err());
        assert!(name_from_url("https://example.com/..").is_err());
    }
}
