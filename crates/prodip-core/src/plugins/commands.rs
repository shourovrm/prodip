//! Slash commands: `commands/<name>.md` becomes `/<name>`. The file is a
//! prompt template; `$ARGUMENTS` (Claude Code's word) or `$ARGS` is replaced
//! by what the user typed after the command.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::{Plugin, content_dirs, frontmatter_value, without_frontmatter};
use crate::{Context, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    /// Without the slash.
    pub name: String,
    pub description: String,
    /// The file's text after its frontmatter.
    pub template: String,
}

impl Command {
    /// The prompt for `/<name> arguments`. A template that names no
    /// arguments gets them appended, so nothing the user typed is lost.
    #[must_use]
    pub fn expand(&self, arguments: &str) -> String {
        let names_arguments =
            self.template.contains("$ARGUMENTS") || self.template.contains("$ARGS");
        if !names_arguments && !arguments.is_empty() {
            return format!("{}\n\n{arguments}", self.template.trim_end());
        }
        self.template
            .replace("$ARGUMENTS", arguments)
            .replace("$ARGS", arguments)
    }
}

/// The same folders as skills, with `commands` in place of `skills`.
///
/// # Errors
/// Fails when no home folder is known.
pub fn command_dirs(project_dir: &Path, trusted: bool, plugins: &[Plugin]) -> Result<Vec<PathBuf>> {
    content_dirs("commands", project_dir, trusted, plugins)
}

/// Every `<dir>/<name>.md`; a name seen twice keeps the first.
///
/// # Errors
/// Fails when a folder that exists or a command file cannot be read.
pub fn discover(dirs: &[PathBuf]) -> Result<Vec<Command>> {
    let mut seen = BTreeSet::new();
    let mut commands = Vec::new();
    for dir in dirs {
        for path in markdown_files(dir)? {
            let command = read_command(&path)?;
            if seen.insert(command.name.clone()) {
                commands.push(command);
            }
        }
    }
    Ok(commands)
}

fn markdown_files(dir: &Path) -> Result<Vec<PathBuf>> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for item in fs::read_dir(dir).context(format!("listing {}", dir.display()))? {
        let path = item.context(format!("listing {}", dir.display()))?.path();
        if path.extension().is_some_and(|extension| extension == "md") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn read_command(path: &Path) -> Result<Command> {
    let text = fs::read_to_string(path).context(format!("reading {}", path.display()))?;
    let name = path
        .file_stem()
        .context(format!("{} has no file name", path.display()))?
        .to_string_lossy()
        .into_owned();
    Ok(Command {
        name,
        description: frontmatter_value(&text, "description").unwrap_or_default(),
        template: without_frontmatter(&text).to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::temp_dir;

    #[test]
    fn files_become_commands_and_expand() {
        let root = temp_dir("commands");
        let first = root.join("first");
        let second = root.join("second");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        fs::write(
            first.join("fix.md"),
            "---\ndescription: Fix an issue\n---\nFix issue $ARGUMENTS, then $ARGS again.\n",
        )
        .unwrap();
        fs::write(second.join("fix.md"), "shadowed").unwrap();
        fs::write(second.join("review.md"), "Review the diff.\n").unwrap();
        fs::write(second.join("notes.txt"), "not a command").unwrap();

        let commands = discover(&[first, second]).unwrap();
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[0].name, "fix");
        assert_eq!(commands[0].description, "Fix an issue");
        assert_eq!(
            commands[0].expand("#12"),
            "Fix issue #12, then #12 again.\n"
        );
        assert_eq!(commands[1].expand(""), "Review the diff.\n");
        assert_eq!(
            commands[1].expand("only main.rs"),
            "Review the diff.\n\nonly main.rs"
        );
        fs::remove_dir_all(&root).unwrap();
    }
}
