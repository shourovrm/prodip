//! The system prompt. It is kept short so the model works freely, and its
//! parts are ordered from least to most likely to change, so that prompt
//! caching can reuse the start of every request.

use std::fmt::Write as _;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::plugins::skills::Skill;

const ROLE: &str = "You are Prodip, a coding agent in the user's terminal. \
Use the tools to read, change and run things in the project. Work in small steps and check \
each one, for example by running the tests. The user sees every tool call, so keep your \
own messages short. Reply in the language the user writes in.";

/// Builds the system prompt from the project's instructions and the skills.
#[must_use]
pub fn system_prompt(project_dir: &Path, instructions: Option<&str>, skills: &[Skill]) -> String {
    let mut prompt = format!("{ROLE}\n\nProject folder: {}\n", project_dir.display());
    if let Some(instructions) = instructions {
        let _ = write!(
            prompt,
            "\n# Project instructions\n{}\n",
            instructions.trim()
        );
    }
    if !skills.is_empty() {
        prompt.push_str(
            "\n# Skills\nBefore a task a skill covers, read its SKILL.md and follow it.\n",
        );
        for skill in skills {
            let _ = writeln!(
                prompt,
                "- {}: {} ({})",
                skill.name,
                skill.description,
                skill.path.display()
            );
        }
    }
    prompt
}

/// The project's instructions: `AGENTS.md`, or `CLAUDE.md` when there is no
/// `AGENTS.md`. A `CLAUDE.md` that is only `@AGENTS.md`-style imports has its
/// imported files read instead.
#[must_use]
pub fn project_instructions(project_dir: &Path) -> Option<String> {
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
        let prompt = system_prompt(Path::new("/p"), None, &skills);
        assert!(prompt.contains("- pdf: Work with PDFs (/s/pdf/SKILL.md)"));
    }
}
