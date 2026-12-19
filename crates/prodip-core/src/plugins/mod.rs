//! Plugins: folders that add skills, commands, hooks and MCP servers, laid out
//! as in Claude Code (decision D-013). Nothing in a plugin runs inside the
//! Prodip process.
//!
//! A plugin lives in `<data_dir>/plugins/<name>/` or, in a trusted project,
//! `<project>/.prodip/plugins/<name>/`, and may hold `plugin.toml`,
//! `skills/`, `commands/`, `hooks/hooks.toml` and `mcp.toml`.

pub mod commands;
pub mod hooks;
pub mod manage;
pub mod mcp;
pub mod skills;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::{Context, Result, paths};

/// The optional `plugin.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Manifest {
    pub name: Option<String>,
    pub version: Option<String>,
    pub description: Option<String>,
    /// The oldest Prodip version the plugin works with.
    pub min_prodip: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plugin {
    /// The folder name; it is what `disabled`, the lock file and commands use.
    pub name: String,
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub enabled: bool,
}

/// `<data_dir>/plugins`, where the user's plugins are installed.
///
/// # Errors
/// Fails when no home folder is known.
pub fn user_plugins_dir() -> Result<PathBuf> {
    Ok(paths::data_dir()?.join("plugins"))
}

/// The user's plugins, then, in a trusted project, the project's. Plugins
/// named in `<user_plugins_dir>/disabled` are listed with `enabled: false`.
///
/// # Errors
/// Fails when a plugin folder or manifest cannot be read or parsed.
pub fn discover(user_plugins_dir: &Path, project_dir: &Path, trusted: bool) -> Result<Vec<Plugin>> {
    let disabled = read_disabled(user_plugins_dir)?;
    let mut parents = vec![user_plugins_dir.to_path_buf()];
    if trusted {
        parents.push(project_dir.join(".prodip/plugins"));
    }
    let mut plugins = Vec::new();
    for parent in parents {
        for dir in subfolders(&parent)? {
            plugins.push(read_plugin(dir, &disabled)?);
        }
    }
    Ok(plugins)
}

/// The names in `<user_plugins_dir>/disabled`, one per line.
///
/// # Errors
/// Fails when the file exists but cannot be read.
pub fn read_disabled(user_plugins_dir: &Path) -> Result<BTreeSet<String>> {
    let path = user_plugins_dir.join("disabled");
    if !path.exists() {
        return Ok(BTreeSet::new());
    }
    let text = fs::read_to_string(&path).context(format!("reading {}", path.display()))?;
    let names = text.lines().map(str::trim).filter(|line| !line.is_empty());
    Ok(names.map(String::from).collect())
}

fn read_plugin(dir: PathBuf, disabled: &BTreeSet<String>) -> Result<Plugin> {
    let name = dir
        .file_name()
        .context(format!("{} has no folder name", dir.display()))?
        .to_string_lossy()
        .into_owned();
    let manifest_path = dir.join("plugin.toml");
    let manifest = if manifest_path.exists() {
        let text = fs::read_to_string(&manifest_path)
            .context(format!("reading {}", manifest_path.display()))?;
        toml::from_str(&text).context(format!("parsing {}", manifest_path.display()))?
    } else {
        Manifest::default()
    };
    Ok(Plugin {
        enabled: !disabled.contains(&name),
        name,
        dir,
        manifest,
    })
}

/// The folders directly inside `dir`, sorted, leaving out hidden ones such as
/// a staging folder; none when `dir` does not exist.
pub(crate) fn subfolders(dir: &Path) -> Result<Vec<PathBuf>> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut folders = Vec::new();
    for item in fs::read_dir(dir).context(format!("listing {}", dir.display()))? {
        let path = item.context(format!("listing {}", dir.display()))?.path();
        let hidden = path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with('.'));
        if path.is_dir() && !hidden {
            folders.push(path);
        }
    }
    folders.sort();
    Ok(folders)
}

/// The user's own folder for skills or commands, then Claude Code's, then
/// each enabled plugin's, then, in a trusted project, the project's
/// `.prodip` and `.claude` folders. `kind` is `"skills"` or `"commands"`.
pub(crate) fn content_dirs(
    kind: &str,
    project_dir: &Path,
    trusted: bool,
    plugins: &[Plugin],
) -> Result<Vec<PathBuf>> {
    let mut dirs = vec![paths::config_dir()?.join(kind)];
    if let Some(home) = std::env::home_dir() {
        dirs.push(home.join(".claude").join(kind));
    }
    for plugin in plugins.iter().filter(|plugin| plugin.enabled) {
        dirs.push(plugin.dir.join(kind));
    }
    if trusted {
        dirs.push(project_dir.join(".prodip").join(kind));
        dirs.push(project_dir.join(".claude").join(kind));
    }
    Ok(dirs)
}

/// The value of `key` in the `---` block at the top of a markdown file. Only
/// what skills and commands use is read: `key: value`, a quoted value, and a
/// `|` or `>` block of indented lines, which are joined with spaces.
pub(crate) fn frontmatter_value(text: &str, key: &str) -> Option<String> {
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let block: Vec<&str> = lines.take_while(|line| line.trim() != "---").collect();
    let position = block
        .iter()
        .position(|line| line.split_once(':').is_some_and(|(name, _)| name == key))?;
    let (_, value) = block[position].split_once(':')?;
    let value = value.trim();
    if value.starts_with('|') || value.starts_with('>') {
        let indented = block[position + 1..]
            .iter()
            .take_while(|line| line.starts_with([' ', '\t']));
        let joined: Vec<&str> = indented.map(|line| line.trim()).collect();
        return Some(joined.join(" "));
    }
    Some(unquote(value).to_string())
}

/// The text after the closing `---` of the frontmatter, or all of it.
pub(crate) fn without_frontmatter(text: &str) -> &str {
    let Some(rest) = text.strip_prefix("---\n") else {
        return text;
    };
    match rest.find("\n---") {
        Some(end) => {
            let after = &rest[end + "\n---".len()..];
            after.strip_prefix('\n').unwrap_or(after)
        }
        None => text,
    }
}

fn unquote(value: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return inner;
        }
    }
    value
}

#[cfg(test)]
pub(crate) fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("prodip-plugins-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_values_are_read_by_hand() {
        let text = "---\nname: review\ndescription: \"Checks code: carefully\"\nlong: |\n  one\n  two\nafter: x\n---\nBody\n";
        assert_eq!(frontmatter_value(text, "name").as_deref(), Some("review"));
        assert_eq!(
            frontmatter_value(text, "description").as_deref(),
            Some("Checks code: carefully")
        );
        assert_eq!(frontmatter_value(text, "long").as_deref(), Some("one two"));
        assert_eq!(frontmatter_value(text, "missing"), None);
        assert_eq!(frontmatter_value("no frontmatter", "name"), None);
        assert_eq!(without_frontmatter(text), "Body\n");
        assert_eq!(without_frontmatter("Just text"), "Just text");
    }

    #[test]
    fn discovery_reads_manifests_and_the_disabled_list() {
        let root = temp_dir("discover");
        let user = root.join("plugins");
        let project = root.join("project");
        fs::create_dir_all(user.join("alpha")).unwrap();
        fs::create_dir_all(user.join("beta")).unwrap();
        fs::create_dir_all(user.join(".staging-gamma")).unwrap();
        fs::create_dir_all(project.join(".prodip/plugins/local")).unwrap();
        fs::write(user.join("alpha/plugin.toml"), "version = \"1.2.0\"\n").unwrap();
        fs::write(user.join("disabled"), "beta\n").unwrap();

        let untrusted = discover(&user, &project, false).unwrap();
        let names: Vec<(&str, bool)> = untrusted
            .iter()
            .map(|p| (p.name.as_str(), p.enabled))
            .collect();
        assert_eq!(names, [("alpha", true), ("beta", false)]);
        assert_eq!(untrusted[0].manifest.version.as_deref(), Some("1.2.0"));
        let trusted = discover(&user, &project, true).unwrap();
        assert_eq!(trusted.len(), 3);
        assert_eq!(trusted[2].name, "local");
        fs::remove_dir_all(&root).unwrap();
    }
}
