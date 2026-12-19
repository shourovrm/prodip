//! What Prodip remembers between sessions, in Claude Code's style but light
//! on the context window.
//!
//! Instruction files are written by people: the user's `AGENTS.md` in the
//! config folder for every project, and a project's `AGENTS.local.md` for
//! one person's notes kept out of git. Automatic memory is written by the
//! model: one folder per project holding `MEMORY.md`, an index with one line
//! per memory, and one small file per memory. Only the index goes into the
//! system prompt, and the model reads a memory file when its line matters, so
//! a session never starts with the whole memory.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use crate::{Context, Result, paths};

/// The index is cut to this many characters in the system prompt.
const INDEX_CHARS: usize = 2_000;

/// A project's personal instructions, not meant for git.
pub const LOCAL_INSTRUCTIONS: &str = "AGENTS.local.md";

/// `<config_dir>/AGENTS.md`: the user's instructions for every project.
///
/// # Errors
/// Fails when there is no home folder.
pub fn user_instructions_path() -> Result<PathBuf> {
    Ok(paths::config_dir()?.join("AGENTS.md"))
}

/// The user's `AGENTS.md`, or `None` when there is none.
///
/// # Errors
/// Fails when there is no home folder or the file cannot be read.
pub fn user_instructions() -> Result<Option<String>> {
    read_if_present(&user_instructions_path()?)
}

/// `<data_dir>/memory/<project slug>/`, such as
/// `~/.local/share/prodip/memory/-home-me-app/`.
///
/// # Errors
/// Fails when there is no home folder.
pub fn memory_dir(project_dir: &Path) -> Result<PathBuf> {
    Ok(paths::data_dir()?.join("memory").join(slug(project_dir)))
}

/// `/home/me/my app` gives `-home-me-my-app`.
fn slug(project_dir: &Path) -> String {
    project_dir
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Reads a file, or `None` when it does not exist.
///
/// # Errors
/// Fails when the file exists but cannot be read.
pub fn read_if_present(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).context(format!("reading {}", path.display())),
    }
}

/// The memory part of the system prompt: how to use and save memories,
/// then the index, cut to a fixed size.
///
/// # Errors
/// Fails when there is no home folder or the index cannot be read.
pub fn prompt_section(project_dir: &Path) -> Result<String> {
    let dir = memory_dir(project_dir)?;
    let index = read_if_present(&dir.join("MEMORY.md"))?.unwrap_or_default();
    let mut section = format!(
        "Notes from earlier sessions are indexed below; read a note's file only when its line \
is relevant to the task.\nTo save a note worth keeping, write a small file in {} and add one \
line \"- [title](file.md) — hook\" to MEMORY.md there; update a note rather than add a duplicate.\n",
        dir.display()
    );
    section.push_str(&cut_index(index.trim(), INDEX_CHARS));
    Ok(section)
}

/// Whole lines of the index up to `limit` characters, with a note when cut.
fn cut_index(index: &str, limit: usize) -> String {
    if index.chars().count() <= limit {
        return index.to_string();
    }
    let mut kept = String::new();
    for line in index.lines() {
        if kept.chars().count() + line.chars().count() + 1 > limit {
            break;
        }
        kept.push_str(line);
        kept.push('\n');
    }
    kept.push_str("[index cut: read MEMORY.md for the rest]");
    kept
}

/// The `#` shortcut: adds `- text` to the project's `MEMORY.md`, creating
/// it, and returns its path.
///
/// # Errors
/// Fails when the folder or the file cannot be written.
pub fn remember(project_dir: &Path, text: &str) -> Result<PathBuf> {
    let dir = memory_dir(project_dir)?;
    fs::create_dir_all(&dir).context(format!("creating {}", dir.display()))?;
    let path = dir.join("MEMORY.md");
    append_line(&path, text)?;
    Ok(path)
}

/// Appends `- text` on a line of its own, even when the file's last line
/// has no newline.
fn append_line(path: &Path, text: &str) -> Result<()> {
    let existing = read_if_present(path)?.unwrap_or_default();
    let separator = if existing.is_empty() || existing.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .context(format!("opening {}", path.display()))?;
    writeln!(file, "{separator}- {}", text.trim()).context(format!("writing {}", path.display()))
}

/// The instruction files and the memory index that exist, for `/memory`:
/// the user's `AGENTS.md`, the project's `AGENTS.md` or `CLAUDE.md`, its
/// `AGENTS.local.md`, and `MEMORY.md`.
///
/// # Errors
/// Fails when there is no home folder.
pub fn files(project_dir: &Path) -> Result<Vec<PathBuf>> {
    let project_file = if project_dir.join("AGENTS.md").exists() {
        project_dir.join("AGENTS.md")
    } else {
        project_dir.join("CLAUDE.md")
    };
    let candidates = [
        user_instructions_path()?,
        project_file,
        project_dir.join(LOCAL_INSTRUCTIONS),
        memory_dir(project_dir)?.join("MEMORY.md"),
    ];
    Ok(candidates
        .into_iter()
        .filter(|path| path.exists())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_keep_only_letters_and_digits() {
        assert_eq!(slug(Path::new("/home/me/my app")), "-home-me-my-app");
    }

    #[test]
    fn a_long_index_is_cut_at_a_line() {
        let index = "- [a](a.md) — one\n- [b](b.md) — two\n";
        assert_eq!(cut_index(index.trim(), 100), index.trim());
        assert_eq!(
            cut_index(index, 20),
            "- [a](a.md) — one\n[index cut: read MEMORY.md for the rest]"
        );
    }

    #[test]
    fn missing_files_read_as_none() {
        assert_eq!(read_if_present(Path::new("/nonexistent/x")).unwrap(), None);
    }

    #[test]
    fn remember_appends_lines_on_their_own() {
        let dir = std::env::temp_dir().join(format!("prodip-memory-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("MEMORY.md");
        fs::write(&path, "- first").unwrap();
        append_line(&path, "second").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "- first\n- second\n");
        fs::remove_dir_all(&dir).unwrap();
    }
}
