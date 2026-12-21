//! The footer under the input: a line for what is running, then the status
//! bar, one line of parts split by pipes as in Claude Code's bar:
//! provider | model · effort | folder ⎇ branch | context | agents |
//! sessions | mode | money.

use std::fmt::Write;
use std::path::{Path, PathBuf};

use crossterm::style::Color;
use prodip_core::config::StatusItem;
use prodip_core::peers::PeerState;

use super::text::{ACCENT, ADDED, BORDER, CLAY, DIM, ERROR, Line, Style};
use super::view::{Ui, mode_name, spread};

const TEAL: Color = Color::Rgb {
    r: 0x5f,
    g: 0xb8,
    b: 0xb0,
};
const SPINNER: [char; 4] = ['◐', '◓', '◑', '◒'];
const SPARK: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
const SEPARATOR: &str = " | ";

impl Ui {
    /// The activity line, then the status bar.
    pub(super) fn footer(&self, columns: usize) -> Vec<Line> {
        vec![self.activity_line(columns), self.status_bar()]
    }

    fn status_bar(&self) -> Line {
        let shows = |item: StatusItem| self.config.statusline.show.contains(&item);
        let mut parts = Vec::new();
        if shows(StatusItem::Model) {
            let provider = match &self.routed_provider {
                Some(upstream) => format!("{} → {upstream}", self.config.provider),
                None => self.config.provider.clone(),
            };
            parts.push((provider, TEAL));
            parts.push((self.model_and_effort(), CLAY));
        }
        parts.push((self.place(), BORDER));
        if shows(StatusItem::Context) {
            parts.push((self.context_text(), self.context_color()));
        }
        let running = super::agents::running(self);
        if running > 0 {
            parts.push((format!("agents ◐ {running}"), BORDER));
        }
        if !self.other_sessions.is_empty() {
            parts.push((self.sessions_text(), BORDER));
        }
        if shows(StatusItem::Mode) {
            parts.push((mode_name(self.mode).to_string(), ACCENT));
        }
        // Last, as the longest part and the first to be cut on a narrow window.
        let money = self.money();
        if !money.is_empty() {
            parts.push((money, ADDED));
        }
        let mut line = Line::default();
        for (index, (text, color)) in parts.iter().enumerate() {
            if index > 0 {
                line.push(SEPARATOR, Style::color(DIM));
            }
            line.push(text, Style::color(*color));
        }
        line
    }

    /// `sessions 2◐ 1?`: the other sessions working and waiting for an answer.
    fn sessions_text(&self) -> String {
        let working = self.sessions_in(PeerState::Working);
        let waiting = self.sessions_in(PeerState::Waiting);
        let idle = self.other_sessions.len() - working - waiting;
        let mut text = "sessions".to_string();
        for (count, mark) in [(working, "◐"), (waiting, "?"), (idle, "·")] {
            if count > 0 {
                let _ = write!(text, " {count}{mark}");
            }
        }
        text
    }

    fn model_and_effort(&self) -> String {
        let effort = self
            .config
            .models
            .get(&self.model)
            .and_then(|options| options.reasoning_effort.as_deref());
        match effort {
            Some(effort) => format!("{} · {effort}", self.model),
            None => self.model.clone(),
        }
    }

    /// The folder's own name and the git branch: `prodip ⎇ main`.
    fn place(&self) -> String {
        let folder = Path::new(&self.folder)
            .file_name()
            .map_or(self.folder.clone(), |name| {
                name.to_string_lossy().into_owned()
            });
        match &self.branch {
            Some(branch) => format!("{folder} ⎇ {branch}"),
            None => folder,
        }
    }

    /// `ctx ▃ 41%`, or the token count while the window is unknown. `~`
    /// marks an estimate made before the first answer.
    fn context_text(&self) -> String {
        let estimate = if self.tokens_estimated { "~" } else { "" };
        match self.context_percent() {
            Some(percent) => format!("ctx {} {estimate}{percent}%", spark(percent)),
            None => format!("ctx {estimate}{} tokens", self.prompt_tokens),
        }
    }

    fn context_percent(&self) -> Option<u64> {
        self.context_window
            .filter(|window| *window > 0)
            .map(|window| self.prompt_tokens * 100 / window)
    }

    /// Green, amber as automatic compaction nears, red at or past it.
    fn context_color(&self) -> Color {
        let Some(percent) = self.context_percent() else {
            return DIM;
        };
        let limit = if self.config.compact.auto {
            u64::from(self.config.compact.at_percent)
        } else {
            100
        };
        if percent >= limit {
            ERROR
        } else if percent * 10 >= limit * 7 {
            ACCENT
        } else {
            ADDED
        }
    }

    fn money(&self) -> String {
        let mut items = Vec::new();
        for item in &self.config.statusline.show {
            items.extend(self.money_item(*item));
        }
        items.join(" · ")
    }

    fn money_item(&self, item: StatusItem) -> Option<String> {
        match item {
            // Providers other than OpenRouter report no prices, so a cost of
            // $0 would mislead; it shows once something was spent.
            StatusItem::Cost if self.account.is_some() || self.total_cost > 0.0 => {
                Some(format!("${:.2} session", self.total_cost))
            }
            StatusItem::Balance => self
                .account
                .map(|account| format!("${:.2} left", account.balance)),
            StatusItem::Today => self
                .account
                .and_then(|account| account.today)
                .map(|today| format!("${today:.2} today")),
            StatusItem::Month => self
                .account
                .and_then(|account| account.month)
                .map(|month| format!("${month:.2} this month")),
            StatusItem::KeyLimit => self
                .account
                .and_then(|account| account.key_limit_left)
                .map(|left| format!("${left:.2} key limit left")),
            StatusItem::Cost | StatusItem::Model | StatusItem::Mode | StatusItem::Context => None,
        }
    }

    /// What is running and any short message on the left, the title on the right.
    fn activity_line(&self, columns: usize) -> Line {
        let mut parts = Vec::new();
        if let Some(since) = self.working_since {
            let frame = SPINNER
                [usize::try_from(since.elapsed().as_millis() / 150).unwrap_or(0) % SPINNER.len()];
            parts.push(format!(
                "{frame} working {}s · Esc stops · Ctrl+Enter sends now",
                since.elapsed().as_secs()
            ));
        }
        if let Some(hint) = &self.hint {
            parts.push(hint.clone());
        }
        if let Some((text, at)) = &self.flash
            && at.elapsed().as_secs() < 3
        {
            parts.push(text.clone());
        }
        let title = self.title.clone().unwrap_or_default();
        spread(&parts.join(" · "), &title, columns, Style::color(DIM))
    }
}

/// One block whose height shows a share from 0 to 100.
fn spark(percent: u64) -> char {
    let index = usize::try_from(percent.min(100) * 7 / 100).unwrap_or(0);
    SPARK[index]
}

/// The checked-out branch of the repository holding `dir`, or a short hash
/// when detached. It reads `.git/HEAD` so that drawing never starts a
/// process; outside a repository there is no branch to show.
pub fn git_branch(dir: &Path) -> Option<String> {
    let dot_git = dir
        .ancestors()
        .map(|folder| folder.join(".git"))
        .find(|path| path.exists())?;
    let git_dir = if dot_git.is_file() {
        // In a worktree `.git` is a file naming the real git folder.
        let pointer = std::fs::read_to_string(&dot_git).ok()?;
        let target = PathBuf::from(pointer.strip_prefix("gitdir:")?.trim());
        dot_git.parent()?.join(target)
    } else {
        dot_git
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    match head.strip_prefix("ref: refs/heads/") {
        Some(branch) => Some(branch.to_string()),
        None => Some(head.chars().take(7).collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prodip_core::config::Config;

    #[test]
    fn the_spark_grows_with_the_share() {
        assert_eq!(spark(0), '▁');
        assert_eq!(spark(50), '▄');
        assert_eq!(spark(100), '█');
        assert_eq!(spark(250), '█');
    }

    #[test]
    fn the_branch_is_read_from_head_and_from_a_worktree_pointer() {
        let root = std::env::temp_dir().join(format!("prodip-branch-{}", std::process::id()));
        let git = root.join("repo/.git");
        std::fs::create_dir_all(&git).unwrap();
        std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::create_dir_all(root.join("repo/src")).unwrap();
        assert_eq!(git_branch(&root.join("repo/src")).as_deref(), Some("main"));
        let real = root.join("real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("HEAD"), "0123456789abcdef\n").unwrap();
        std::fs::create_dir_all(root.join("tree")).unwrap();
        std::fs::write(root.join("tree/.git"), "gitdir: ../real\n").unwrap();
        assert_eq!(git_branch(&root.join("tree")).as_deref(), Some("0123456"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_status_bar_joins_its_parts_with_pipes() {
        let config = Config::default();
        let mut ui = Ui::new(
            (80, 24),
            &config,
            "qwen/qwen4".to_string(),
            PathBuf::from("/x/repos/prodip"),
        );
        ui.branch = Some("main".to_string());
        ui.context_window = Some(1000);
        ui.prompt_tokens = 410;
        ui.tokens_estimated = false;
        let text = ui.status_bar().text();
        assert!(
            text.starts_with("openrouter | qwen/qwen4 | prodip ⎇ main | ctx ▃ 41%"),
            "{text}"
        );
    }
}
