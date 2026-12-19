//! Sessions as append-only JSONL files, one JSON object per line, in pi's
//! format: every line has an `id` and a `parentId`, so one file can hold
//! branches. A crash loses at most the line being written (decision D-010).

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::compact;
use crate::message::{Message, Role, Usage};
use crate::{Context, Error, Result};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    pub parent_id: Option<String>,
    pub time_ms: u64,
    #[serde(flatten)]
    pub kind: EntryKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EntryKind {
    /// The first line of every file.
    Header {
        project: PathBuf,
        model: String,
    },
    Message {
        message: Message,
    },
    Usage {
        usage: Usage,
    },
    Title {
        title: String,
    },
    /// Everything before this entry was compacted into `summary`.
    Compaction {
        summary: String,
    },
}

/// An open session file that new entries are appended to.
#[derive(Debug)]
pub struct Session {
    path: PathBuf,
    file: File,
    last_id: Option<String>,
    /// Whether the file holds a title entry.
    titled: bool,
}

/// One line of the session list.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub path: PathBuf,
    pub project: PathBuf,
    /// The title, or else the first user message, cut to 80 characters.
    pub title: String,
    pub modified: SystemTime,
    /// Messages in the file, on every branch.
    pub message_count: usize,
}

/// One search result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub path: PathBuf,
    /// The matching message text around the match, cut to 200 characters.
    pub text: String,
}

impl Session {
    /// Starts a new file named `<unix-ms>-<short id>.jsonl` with a header line.
    ///
    /// # Errors
    /// Fails when the folder or the file cannot be created or written.
    pub fn create(sessions_dir: &Path, project_dir: &Path, model: &str) -> Result<Self> {
        let (path, file) = create_file(sessions_dir)?;
        let mut session = Self {
            path,
            file,
            last_id: None,
            titled: false,
        };
        session.append(EntryKind::Header {
            project: project_dir.to_path_buf(),
            model: model.to_string(),
        })?;
        Ok(session)
    }

    /// Opens a file to read its entries and append to it. A torn last line,
    /// left by a crash, is cut off so the next line starts clean.
    ///
    /// # Errors
    /// Fails when the file cannot be read or a complete line is not an entry.
    pub fn open(path: &Path) -> Result<(Self, Vec<Entry>)> {
        let text = fs::read_to_string(path).context(format!("reading {}", path.display()))?;
        let entries = parse_entries(&text, path)?;
        let file = OpenOptions::new()
            .append(true)
            .open(path)
            .context(format!("opening {}", path.display()))?;
        let complete_length = text.rfind('\n').map_or(0, |index| index + 1);
        if complete_length < text.len() {
            file.set_len(complete_length as u64)
                .context(format!("cutting the torn last line of {}", path.display()))?;
        }
        let last_id = entries.last().map(|entry| entry.id.clone());
        let titled = entries
            .iter()
            .any(|entry| matches!(entry.kind, EntryKind::Title { .. }));
        let session = Self {
            path: path.to_path_buf(),
            file,
            last_id,
            titled,
        };
        Ok((session, entries))
    }

    /// # Errors
    /// Fails when the line cannot be written.
    pub fn append_message(&mut self, message: &Message) -> Result<()> {
        self.append(EntryKind::Message {
            message: message.clone(),
        })
    }

    /// # Errors
    /// Fails when the line cannot be written.
    pub fn append_usage(&mut self, usage: &Usage) -> Result<()> {
        self.append(EntryKind::Usage { usage: *usage })
    }

    /// # Errors
    /// Fails when the line cannot be written.
    pub fn append_compaction(&mut self, summary: &str) -> Result<()> {
        self.append(EntryKind::Compaction {
            summary: summary.to_string(),
        })
    }

    /// # Errors
    /// Fails when the line cannot be written.
    pub fn set_title(&mut self, title: &str) -> Result<()> {
        self.append(EntryKind::Title {
            title: title.to_string(),
        })?;
        self.titled = true;
        Ok(())
    }

    #[must_use]
    pub fn has_title(&self) -> bool {
        self.titled
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The folder beside the file for generated images and videos. The tool
    /// that writes there creates it.
    #[must_use]
    pub fn files_dir(&self) -> PathBuf {
        self.path.with_extension("")
    }

    /// Writes one line in one call, then flushes, so a crash cannot leave
    /// half of two lines.
    fn append(&mut self, kind: EntryKind) -> Result<()> {
        let entry = Entry {
            id: new_id(),
            parent_id: self.last_id.clone(),
            time_ms: now_ms(),
            kind,
        };
        let mut line = serde_json::to_string(&entry).context("encoding a session entry")?;
        line.push('\n');
        self.file
            .write_all(line.as_bytes())
            .context(format!("writing {}", self.path.display()))?;
        self.file
            .flush()
            .context(format!("writing {}", self.path.display()))?;
        self.last_id = Some(entry.id);
        Ok(())
    }
}

/// Creates a new, empty file named `<unix-ms>-<short id>.jsonl`.
fn create_file(sessions_dir: &Path) -> Result<(PathBuf, File)> {
    fs::create_dir_all(sessions_dir).context(format!("creating {}", sessions_dir.display()))?;
    let id = new_id();
    let short_id = &id[id.len().saturating_sub(8)..];
    let path = sessions_dir.join(format!("{}-{short_id}.jsonl", now_ms()));
    let file = OpenOptions::new()
        .create_new(true)
        .append(true)
        .open(&path)
        .context(format!("creating {}", path.display()))?;
    Ok((path, file))
}

/// The entries on the branch that ends at the last entry, oldest first.
fn branch(entries: &[Entry]) -> Vec<&Entry> {
    let mut branch = Vec::new();
    let mut next_id = entries.last().map(|entry| entry.id.as_str());
    while let Some(id) = next_id {
        let Some(entry) = entries.iter().rev().find(|entry| entry.id == id) else {
            break;
        };
        branch.push(entry);
        next_id = entry.parent_id.as_deref();
    }
    branch.reverse();
    branch
}

/// The messages on the branch that ends at the last entry, oldest first. A
/// compaction stands for everything before it, so they start there.
#[must_use]
pub fn messages_on_branch(entries: &[Entry]) -> Vec<Message> {
    let branch = branch(entries);
    let start = branch
        .iter()
        .rposition(|entry| matches!(entry.kind, EntryKind::Compaction { .. }))
        .unwrap_or(0);
    let mut messages = Vec::new();
    for entry in &branch[start..] {
        match &entry.kind {
            EntryKind::Message { message } => messages.push(message.clone()),
            EntryKind::Compaction { summary } => messages.push(compact::summary_message(summary)),
            _ => {}
        }
    }
    messages
}

/// Copies the current branch into a new file beside the old one, for
/// `/fork`, and opens it.
///
/// # Errors
/// Fails when either file cannot be read or written.
pub fn fork(path: &Path) -> Result<(Session, Vec<Entry>)> {
    let entries = read_entries(path)?;
    let sessions_dir = path
        .parent()
        .context(format!("{} has no folder", path.display()))?;
    let (new_path, mut file) = create_file(sessions_dir)?;
    let mut text = String::new();
    for entry in branch(&entries) {
        text.push_str(&serde_json::to_string(entry).context("encoding a session entry")?);
        text.push('\n');
    }
    file.write_all(text.as_bytes())
        .context(format!("writing {}", new_path.display()))?;
    drop(file);
    Session::open(&new_path)
}

/// The conversation as markdown, for `/export`: the title, then the user's
/// and the assistant's messages, with each tool call on one line.
#[must_use]
pub fn to_markdown(entries: &[Entry]) -> String {
    let mut markdown = format!("# {}\n", title_of(entries));
    for message in messages_on_branch(entries) {
        let heading = match message.role {
            Role::User => "User",
            Role::Assistant => "Assistant",
            Role::System | Role::Tool => continue,
        };
        let text = message.text();
        if !text.trim().is_empty() {
            let _ = write!(markdown, "\n## {heading}\n\n{}\n", text.trim());
        }
        for call in &message.tool_calls {
            let arguments = compact::cut(&call.arguments, 100);
            let _ = write!(markdown, "\n- `{}({arguments})`\n", call.name);
        }
    }
    markdown
}

/// Deletes the session file and the folder of files it generated.
///
/// # Errors
/// Fails when either cannot be removed.
pub fn delete(path: &Path) -> Result<()> {
    fs::remove_file(path).context(format!("deleting {}", path.display()))?;
    let files_dir = path.with_extension("");
    if files_dir.exists() {
        fs::remove_dir_all(&files_dir).context(format!("deleting {}", files_dir.display()))?;
    }
    Ok(())
}

/// Every session in the folder, newest first.
///
/// # Errors
/// Fails when the folder or a file in it cannot be read.
pub fn list(sessions_dir: &Path) -> Result<Vec<Summary>> {
    let mut summaries = Vec::new();
    for path in session_files(sessions_dir)? {
        let entries = read_entries(&path)?;
        let modified = fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .context(format!("reading the time of {}", path.display()))?;
        let message_count = entries
            .iter()
            .filter(|entry| matches!(entry.kind, EntryKind::Message { .. }))
            .count();
        summaries.push(Summary {
            project: project_of(&entries),
            title: title_of(&entries),
            path,
            modified,
            message_count,
        });
    }
    summaries.sort_by_key(|summary| std::cmp::Reverse(summary.modified));
    Ok(summaries)
}

/// The newest session started in this project, for `--continue`.
///
/// # Errors
/// Fails as [`list`] does.
pub fn latest_for_project(sessions_dir: &Path, project_dir: &Path) -> Result<Option<PathBuf>> {
    for summary in list(sessions_dir)? {
        if summary.project == project_dir {
            return Ok(Some(summary.path));
        }
    }
    Ok(None)
}

/// Messages whose text contains `query`, ignoring case.
///
/// # Errors
/// Fails when the folder or a file in it cannot be read.
pub fn search(sessions_dir: &Path, query: &str) -> Result<Vec<Hit>> {
    let query = query.to_lowercase();
    let mut hits = Vec::new();
    for path in session_files(sessions_dir)? {
        for entry in read_entries(&path)? {
            let EntryKind::Message { message } = entry.kind else {
                continue;
            };
            if let Some(text) = text_around(&message.text(), &query) {
                hits.push(Hit {
                    path: path.clone(),
                    text,
                });
            }
        }
    }
    Ok(hits)
}

fn session_files(sessions_dir: &Path) -> Result<Vec<PathBuf>> {
    if !sessions_dir.exists() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    let listing =
        fs::read_dir(sessions_dir).context(format!("listing {}", sessions_dir.display()))?;
    for item in listing {
        let path = item
            .context(format!("listing {}", sessions_dir.display()))?
            .path();
        if path
            .extension()
            .is_some_and(|extension| extension == "jsonl")
        {
            files.push(path);
        }
    }
    Ok(files)
}

fn read_entries(path: &Path) -> Result<Vec<Entry>> {
    let text = fs::read_to_string(path).context(format!("reading {}", path.display()))?;
    parse_entries(&text, path)
}

/// Every complete line must be an entry; a last line without its newline is
/// what a crash leaves, so it is skipped when it does not parse.
fn parse_entries(text: &str, path: &Path) -> Result<Vec<Entry>> {
    let ends_cleanly = text.ends_with('\n');
    let lines: Vec<&str> = text.lines().collect();
    let mut entries = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let is_torn_candidate = index + 1 == lines.len() && !ends_cleanly;
        match serde_json::from_str(line) {
            Ok(entry) => entries.push(entry),
            Err(_) if is_torn_candidate => {}
            Err(error) => {
                return Err(Error::new(format!(
                    "{} line {}: {error}",
                    path.display(),
                    index + 1
                )));
            }
        }
    }
    Ok(entries)
}

fn project_of(entries: &[Entry]) -> PathBuf {
    for entry in entries {
        if let EntryKind::Header { project, .. } = &entry.kind {
            return project.clone();
        }
    }
    PathBuf::new()
}

fn title_of(entries: &[Entry]) -> String {
    let title = entries.iter().rev().find_map(|entry| match &entry.kind {
        EntryKind::Title { title } => Some(title.clone()),
        _ => None,
    });
    let first_user_text = || {
        entries.iter().find_map(|entry| match &entry.kind {
            EntryKind::Message { message } if message.role == Role::User => Some(message.text()),
            _ => None,
        })
    };
    let text = title.or_else(first_user_text).unwrap_or_default();
    text.chars().take(80).collect()
}

/// Up to 200 characters of `text` starting a little before the match of the
/// lowercase `query`; `None` when it does not occur.
fn text_around(text: &str, query: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let lowercase: Vec<char> = chars
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    let query: Vec<char> = query.chars().collect();
    if query.is_empty() {
        return None;
    }
    let found = lowercase
        .windows(query.len())
        .position(|window| window == query.as_slice())?;
    let start = found.saturating_sub(40);
    Some(chars[start..].iter().take(200).collect())
}

fn now_ms() -> u64 {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    u64::try_from(since_epoch.as_millis()).unwrap_or(u64::MAX)
}

/// A hex id from the time in nanoseconds and a counter, unique within this
/// process and, in practice, across processes.
fn new_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:x}{count:04x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("prodip-session-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_session_reopens_with_its_messages() {
        let dir = temp_dir("reopen");
        let mut session = Session::create(&dir, Path::new("/work/app"), "a/model").unwrap();
        session
            .append_message(&Message::user("Fix the build"))
            .unwrap();
        session
            .append_message(&Message::assistant("Done.", Vec::new()))
            .unwrap();
        session
            .append_usage(&Usage {
                cost: 0.01,
                ..Usage::default()
            })
            .unwrap();
        let path = session.path().to_path_buf();
        assert_eq!(session.files_dir(), path.with_extension(""));
        drop(session);

        let (mut session, entries) = Session::open(&path).unwrap();
        assert_eq!(entries.len(), 4);
        assert_eq!(
            entries[1].parent_id.as_deref(),
            Some(entries[0].id.as_str())
        );
        let messages = messages_on_branch(&entries);
        assert_eq!(
            messages,
            [
                Message::user("Fix the build"),
                Message::assistant("Done.", Vec::new())
            ]
        );
        session.set_title("Build fix").unwrap();
        let (_, entries) = Session::open(&path).unwrap();
        assert_eq!(
            entries[4].parent_id.as_deref(),
            Some(entries[3].id.as_str())
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn titles_are_tracked_across_opening() {
        let dir = temp_dir("titled");
        let mut session = Session::create(&dir, Path::new("/w"), "a/model").unwrap();
        assert!(!session.has_title());
        session.set_title("Named").unwrap();
        assert!(session.has_title());
        let (reopened, _) = Session::open(session.path()).unwrap();
        assert!(reopened.has_title());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_fork_copies_the_branch_and_delete_removes_it() {
        let dir = temp_dir("fork");
        let mut session = Session::create(&dir, Path::new("/w"), "a/model").unwrap();
        session.append_message(&Message::user("hello")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let (mut fork_session, entries) = fork(session.path()).unwrap();
        assert_ne!(fork_session.path(), session.path());
        assert_eq!(messages_on_branch(&entries), [Message::user("hello")]);
        fork_session.append_message(&Message::user("more")).unwrap();
        let (_, original) = Session::open(session.path()).unwrap();
        assert_eq!(original.len(), 2);
        let fork_path = fork_session.path().to_path_buf();
        fs::create_dir_all(fork_session.files_dir()).unwrap();
        delete(&fork_path).unwrap();
        assert!(!fork_path.exists());
        assert!(!fork_path.with_extension("").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn markdown_export_has_the_title_messages_and_calls() {
        let mut entries = Vec::new();
        let kinds = [
            EntryKind::Message {
                message: Message::user("Fix it"),
            },
            EntryKind::Message {
                message: Message::assistant(
                    "",
                    vec![crate::message::ToolCall {
                        id: "c".into(),
                        name: "read".into(),
                        arguments: "{\"path\":\"a\"}".into(),
                    }],
                ),
            },
            EntryKind::Message {
                message: Message::tool_result("c", "contents"),
            },
            EntryKind::Message {
                message: Message::assistant("Done.", Vec::new()),
            },
            EntryKind::Title {
                title: "Fix".into(),
            },
        ];
        for (index, kind) in kinds.into_iter().enumerate() {
            entries.push(Entry {
                id: index.to_string(),
                parent_id: index.checked_sub(1).map(|parent| parent.to_string()),
                time_ms: 0,
                kind,
            });
        }
        assert_eq!(
            to_markdown(&entries),
            "# Fix\n\n## User\n\nFix it\n\n- `read({\"path\":\"a\"})`\n\n## Assistant\n\nDone.\n"
        );
    }

    #[test]
    fn a_torn_last_line_is_skipped_and_cut() {
        let dir = temp_dir("torn");
        let mut session = Session::create(&dir, Path::new("/work/app"), "a/model").unwrap();
        session.append_message(&Message::user("hello")).unwrap();
        let path = session.path().to_path_buf();
        drop(session);
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"{\"id\":\"half").unwrap();

        let (mut session, entries) = Session::open(&path).unwrap();
        assert_eq!(entries.len(), 2);
        session.append_message(&Message::user("again")).unwrap();
        let (_, entries) = Session::open(&path).unwrap();
        assert_eq!(entries.len(), 3);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_broken_middle_line_is_an_error() {
        let dir = temp_dir("broken");
        let path = dir.join("1-a.jsonl");
        fs::write(&path, "not json\n").unwrap();
        let error = Session::open(&path).unwrap_err();
        assert!(error.to_string().contains("line 1"), "{error}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_branch_follows_parent_ids() {
        let entry = |id: &str, parent: Option<&str>, text: &str| Entry {
            id: id.to_string(),
            parent_id: parent.map(ToString::to_string),
            time_ms: 0,
            kind: EntryKind::Message {
                message: Message::user(text),
            },
        };
        let entries = [
            entry("a", None, "one"),
            entry("b", Some("a"), "two"),
            entry("c", Some("a"), "two, edited"),
        ];
        assert_eq!(
            messages_on_branch(&entries),
            [Message::user("one"), Message::user("two, edited")]
        );
    }

    #[test]
    fn list_latest_and_search() {
        let dir = temp_dir("list");
        let mut first = Session::create(&dir, Path::new("/work/one"), "a/model").unwrap();
        first
            .append_message(&Message::user("Explain the Parser module"))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut second = Session::create(&dir, Path::new("/work/two"), "a/model").unwrap();
        second.append_message(&Message::user("hello")).unwrap();
        second.set_title("Greeting").unwrap();

        let summaries = list(&dir).unwrap();
        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[1].message_count, 1);
        assert_eq!(summaries[0].title, "Greeting");
        assert_eq!(summaries[1].title, "Explain the Parser module");
        let latest = latest_for_project(&dir, Path::new("/work/one")).unwrap();
        assert_eq!(latest.as_deref(), Some(first.path()));
        assert_eq!(
            latest_for_project(&dir, Path::new("/elsewhere")).unwrap(),
            None
        );

        let hits = search(&dir, "parser").unwrap();
        assert_eq!(
            hits,
            [Hit {
                path: first.path().to_path_buf(),
                text: "Explain the Parser module".to_string()
            }]
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
