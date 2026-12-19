//! The system prompt. It is kept short so the model works freely, and its
//! parts are ordered from least to most likely to change, so that prompt
//! caching can reuse the start of every request.

use std::fmt::Write as _;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::memory::LOCAL_INSTRUCTIONS;
use crate::plugins::skills::Skill;

const ROLE: &str = "You are Prodip, a coding agent in the user's terminal. \
Use the tools to read, change and run things in the project. Work in small steps and check \
each one, for example by running the tests. The user sees every tool call, so keep your \
own messages short. Always answer in the language of the user's last message, also after \
tool calls.";

/// The section headings of the system prompt, in order, so `/context` can
/// count each one.
const SECTION_NAMES: [&str; 4] = [
    "User instructions",
    "Project instructions",
    "Skills",
    "Memory",
];

/// Put before each user message with the date. Small models drift into
/// another language after tool calls despite the system prompt; a note at
/// the end of the conversation holds them. It defers to a language the user
/// asked for, so "always answer in Bangla" keeps working.
pub const LANGUAGE_NOTE: &str =
    "(Answer in the language the user asked for, else in the language of this message.)";

/// `/init` sends this as the user's message.
pub const INIT_PROMPT: &str = "Study this repository: its build files, README, folder layout, \
tests and a few typical source files. Then write a concise AGENTS.md in the project folder for \
coding agents: the commands to build, test, lint and run; the layout, one line per folder; and \
the conventions the code follows that are not obvious from one file. Leave out what any \
developer knows. If AGENTS.md exists, update it instead: keep what is still true, fix what is \
not, and add what is missing.";

/// What the system prompt is built from.
pub struct PromptParts<'a> {
    pub project_dir: &'a Path,
    /// The user's `AGENTS.md` for every project.
    pub user_instructions: Option<&'a str>,
    /// From [`project_instructions`].
    pub project_instructions: Option<&'a str>,
    pub skills: &'a [Skill],
    /// From `memory::prompt_section`.
    pub memory: Option<&'a str>,
}

/// Builds the system prompt: the role, then the parts least likely to
/// change first.
#[must_use]
pub fn system_prompt(parts: &PromptParts) -> String {
    let [user, project, skills, memory] = SECTION_NAMES;
    let mut prompt = format!(
        "{ROLE}\n\nProject folder: {}\n",
        parts.project_dir.display()
    );
    push_section(&mut prompt, user, parts.user_instructions);
    push_section(&mut prompt, project, parts.project_instructions);
    if !parts.skills.is_empty() {
        let _ = write!(
            prompt,
            "\n# {skills}\nBefore a task a skill covers, read its SKILL.md and follow it.\n"
        );
        for skill in parts.skills {
            let _ = writeln!(
                prompt,
                "- {}: {} ({})",
                skill.name,
                skill.description,
                skill.path.display()
            );
        }
    }
    push_section(&mut prompt, memory, parts.memory);
    prompt
}

fn push_section(prompt: &mut String, name: &str, text: Option<&str>) {
    if let Some(text) = text {
        let _ = write!(prompt, "\n# {name}\n{}\n", text.trim());
    }
}

/// The system prompt cut into its named parts, for `/context`: "System
/// prompt" for the start, then each section present.
#[must_use]
pub fn sections(prompt: &str) -> Vec<(&'static str, String)> {
    let mut sections = vec![("System prompt", String::new())];
    for line in prompt.lines() {
        let heading = line.strip_prefix("# ");
        if let Some(name) = SECTION_NAMES
            .into_iter()
            .find(|name| heading == Some(*name))
        {
            sections.push((name, String::new()));
        }
        if let Some((_, text)) = sections.last_mut() {
            text.push_str(line);
            text.push('\n');
        }
    }
    sections
}

/// The project's instructions: `AGENTS.md`, or `CLAUDE.md` when there is no
/// `AGENTS.md`, followed by the personal `AGENTS.local.md`. A `CLAUDE.md`
/// that is only `@AGENTS.md`-style imports has its imported files read instead.
#[must_use]
pub fn project_instructions(project_dir: &Path) -> Option<String> {
    let shared = shared_instructions(project_dir);
    let local = std::fs::read_to_string(project_dir.join(LOCAL_INSTRUCTIONS)).ok();
    match (shared, local) {
        (Some(shared), Some(local)) => Some(format!("{shared}\n{local}")),
        (shared, local) => shared.or(local),
    }
}

fn shared_instructions(project_dir: &Path) -> Option<String> {
    let agents = std::fs::read_to_string(project_dir.join("AGENTS.md"));
    if let Ok(text) = agents {
        return Some(text);
    }
    let claude = std::fs::read_to_string(project_dir.join("CLAUDE.md")).ok()?;
    Some(expand_imports(&claude, project_dir))
}

/// Replaces lines of the form `@file` with that file's text.
fn expand_imports(text: &str, project_dir: &Path) -> String {
    let mut expanded = String::new();
    for line in text.lines() {
        let imported = line
            .trim()
            .strip_prefix('@')
            .and_then(|file| std::fs::read_to_string(project_dir.join(file)).ok());
        expanded.push_str(imported.as_deref().unwrap_or(line));
        expanded.push('\n');
    }
    expanded
}

/// A rough token count: about four characters per token. Shown with a `~`
/// until the first answer reports the real count.
#[must_use]
pub fn estimate_tokens(text: &str) -> u64 {
    u64::try_from(text.chars().count() / 4).unwrap_or(u64::MAX)
}

/// `[2026-12-19 15:30 UTC]`, put in front of each user message rather than
/// in the system prompt, so the system prompt never changes and stays cached.
#[must_use]
pub fn date_line(now: SystemTime) -> String {
    let seconds = now
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let days = i64::try_from(seconds / 86_400).unwrap_or(0);
    let (year, month, day) = civil_date(days);
    let minutes_today = (seconds % 86_400) / 60;
    format!(
        "[{year:04}-{month:02}-{day:02} {:02}:{:02} UTC]",
        minutes_today / 60,
        minutes_today % 60
    )
}

/// `2026-12-19`, the UTC date of `time`.
pub(crate) fn iso_date(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let (year, month, day) = civil_date(i64::try_from(seconds / 86_400).unwrap_or(0));
    format!("{year:04}-{month:02}-{day:02}")
}

/// Days since 1970-01-01 to (year, month, day), Howard Hinnant's
/// `civil_from_days` algorithm (<https://howardhinnant.github.io/date_algorithms.html>).
fn civil_date(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn dates_are_formatted_in_utc() {
        let moment = UNIX_EPOCH + Duration::from_mins(29_961_570);
        assert_eq!(date_line(moment), "[2026-12-19 15:30 UTC]");
        assert_eq!(date_line(UNIX_EPOCH), "[1970-01-01 00:00 UTC]");
    }

    #[test]
    fn imports_are_expanded() {
        let dir = std::env::temp_dir().join(format!("prodip-prompt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("AGENTS.md.txt"), "real rules").unwrap();
        assert_eq!(
            expand_imports("@AGENTS.md.txt\nmore", &dir),
            "real rules\nmore\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_prompt_lists_skills_with_their_paths() {
        let skills = [Skill {
            name: "pdf".into(),
            description: "Work with PDFs".into(),
            path: "/s/pdf/SKILL.md".into(),
        }];
        let parts = PromptParts {
            project_dir: Path::new("/p"),
            user_instructions: None,
            project_instructions: None,
            skills: &skills,
            memory: None,
        };
        let prompt = system_prompt(&parts);
        assert!(prompt.contains("- pdf: Work with PDFs (/s/pdf/SKILL.md)"));
    }

    #[test]
    fn sections_come_in_order_and_can_be_told_apart() {
        let parts = PromptParts {
            project_dir: Path::new("/p"),
            user_instructions: Some("mine"),
            project_instructions: Some("# Title inside\nrules"),
            skills: &[],
            memory: Some("- [a](a.md) — note"),
        };
        let prompt = system_prompt(&parts);
        let names: Vec<&str> = sections(&prompt).iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            [
                "System prompt",
                "User instructions",
                "Project instructions",
                "Memory"
            ]
        );
        assert!(sections(&prompt)[2].1.contains("# Title inside\nrules"));
    }

    #[test]
    fn local_instructions_follow_the_project_ones() {
        let dir = std::env::temp_dir().join(format!("prodip-prompt-local-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("AGENTS.md"), "shared").unwrap();
        std::fs::write(dir.join(LOCAL_INSTRUCTIONS), "mine").unwrap();
        assert_eq!(project_instructions(&dir).as_deref(), Some("shared\nmine"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
