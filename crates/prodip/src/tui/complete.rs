//! Suggestions while typing, as in Claude Code: slash commands after a
//! leading `/`, and the project's files and folders after `@`.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

const MAX_SUGGESTIONS: usize = 8;
/// A folder with more files than this is not listed whole.
const MAX_FILES: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    /// The word that replaces the one being typed.
    pub replacement: String,
    pub detail: String,
}

/// What fits the word before the cursor at the end of `input`.
pub fn suggestions(
    input: &str,
    commands: &[(String, String)],
    files: &[String],
) -> Vec<Suggestion> {
    if let Some(typed) = input.strip_prefix('/')
        && !typed.contains(char::is_whitespace)
    {
        return command_suggestions(typed, commands);
    }
    let last_word = input.rsplit(char::is_whitespace).next().unwrap_or_default();
    match last_word.strip_prefix('@') {
        Some(typed) => file_suggestions(typed, files),
        None => Vec::new(),
    }
}

/// The input with its last word replaced by the suggestion.
pub fn apply(input: &str, suggestion: &Suggestion) -> String {
    let keep = input
        .rfind(char::is_whitespace)
        .map_or(0, |index| index + 1);
    let ending = if suggestion.replacement.ends_with('/') {
        ""
    } else {
        " "
    };
    format!("{}{}{ending}", &input[..keep], suggestion.replacement)
}

fn command_suggestions(typed: &str, commands: &[(String, String)]) -> Vec<Suggestion> {
    let starting: Vec<&(String, String)> = commands
        .iter()
        .filter(|(name, _)| name.starts_with(typed))
        .collect();
    let containing = commands
        .iter()
        .filter(|(name, _)| !name.starts_with(typed) && name.contains(typed));
    starting
        .into_iter()
        .chain(containing)
        .take(MAX_SUGGESTIONS)
        .map(|(name, description)| Suggestion {
            replacement: format!("/{name}"),
            detail: description.clone(),
        })
        .collect()
}

fn file_suggestions(typed: &str, files: &[String]) -> Vec<Suggestion> {
    let typed = typed.to_lowercase();
    files
        .iter()
        .filter(|path| path.to_lowercase().contains(&typed))
        .take(MAX_SUGGESTIONS)
        .map(|path| Suggestion {
            replacement: format!("@{path}"),
            detail: String::new(),
        })
        .collect()
}

/// The project's files and folders, shortest paths first. In a git
/// repository git lists them, so ignored files stay out.
pub fn project_files(project_dir: &Path) -> Vec<String> {
    let listed = Command::new("git")
        .args(["ls-files", "--cached", "--others", "--exclude-standard"])
        .current_dir(project_dir)
        .output()
        .ok()
        .filter(|output| output.status.success());
    let files: Vec<String> = match listed {
        Some(output) => String::from_utf8_lossy(&output.stdout)
            .lines()
            .take(MAX_FILES)
            .map(str::to_string)
            .collect(),
        None => walk(project_dir),
    };
    with_folders(files)
}

/// Every file under the folder, without hidden folders and build output.
fn walk(project_dir: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut pending = vec![project_dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "target" || name == "node_modules" {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if let Ok(relative) = path.strip_prefix(project_dir) {
                files.push(relative.to_string_lossy().into_owned());
            }
        }
        if files.len() > MAX_FILES {
            break;
        }
    }
    files
}

fn with_folders(files: Vec<String>) -> Vec<String> {
    let mut all = BTreeSet::new();
    for file in &files {
        let mut folder = Path::new(file).parent();
        while let Some(dir) = folder.filter(|dir| !dir.as_os_str().is_empty()) {
            all.insert(format!("{}/", dir.display()));
            folder = dir.parent();
        }
    }
    all.extend(files);
    let mut sorted: Vec<String> = all.into_iter().collect();
    sorted.sort_by_key(|path| (path.matches('/').count(), path.clone()));
    sorted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands() -> Vec<(String, String)> {
        ["model", "mode", "compact", "scoped-models"]
            .iter()
            .map(|name| ((*name).to_string(), String::new()))
            .collect()
    }

    #[test]
    fn commands_starting_with_the_text_come_first() {
        let found = suggestions("/mod", &commands(), &[]);
        let names: Vec<&str> = found
            .iter()
            .map(|found| found.replacement.as_str())
            .collect();
        assert_eq!(names, ["/model", "/mode", "/scoped-models"]);
        assert!(suggestions("/model qwen", &commands(), &[]).is_empty());
    }

    #[test]
    fn files_follow_an_at_sign_and_replace_it() {
        let files = with_folders(vec!["src/main.rs".to_string(), "README.md".to_string()]);
        assert_eq!(files, ["README.md", "src/", "src/main.rs"]);
        let found = suggestions("look at @mai", &[], &files);
        assert_eq!(apply("look at @mai", &found[0]), "look at @src/main.rs ");
    }
}
