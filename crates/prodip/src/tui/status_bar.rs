//! The footer under the input: a line for what is running, then the status
//! bar: `model · effort  provider  folder ⎇ branch` on the left and
//! `context  mode  money` at the right edge. Subagents and other sessions
//! are in the dashboard, not here.

use std::path::{Path, PathBuf};

use crossterm::style::Color;
use prodip_core::config::StatusItem;

use super::text::{ACCENT, ADDED, BORDER, CLAY, DIM, ERROR, Line, Style, display_width, wrap_line};
use super::view::{Ui, mode_name, spread};

const TEAL: Color = Color::Rgb {
    r: 0x5f,
    g: 0xb8,
    b: 0xb0,
};
const SPINNER: [char; 4] = ['◐', '◓', '◑', '◒'];
const SPARK: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
const GAP: &str = "  ";

impl Ui {
    /// The activity line, then the status bar.
    pub(super) fn footer(&self, columns: usize) -> Vec<Line> {
        vec![self.activity_line(columns), self.status_bar(columns)]
    }

    /// What you work with on the left, what it costs on the right edge.
    /// The right side is laid out first, so a narrow window cuts the folder,
    /// then the provider, never the context, mode or money.
    fn status_bar(&self, columns: usize) -> Line {
        let right = self.status_right();
        let room = columns.saturating_sub(display_width(&right.text()) + 2);
        let mut line = cut(&self.status_left(), room);
        let gap =
            columns.saturating_sub(display_width(&line.text()) + display_width(&right.text()));
        line.push(&" ".repeat(gap), Style::default());
        line.spans.extend(right.spans);
        line
    }

    fn status_left(&self) -> Line {
        let mut parts = Vec::new();
        if self.shows(StatusItem::Model) {
            parts.push((self.model_and_effort(), CLAY));
            let provider = match &self.routed_provider {
                Some(upstream) => format!("{} → {upstream}", self.config.provider),
                None => self.config.provider.clone(),
            };
            parts.push((provider, TEAL));
        }
        parts.push((self.place(), BORDER));
        spaced(&parts)
    }

    fn status_right(&self) -> Line {
        let mut parts = Vec::new();
        if self.shows(StatusItem::Context) {
            parts.push((self.context_text(), self.context_color()));
        }
        if self.shows(StatusItem::Mode) {
            parts.push((mode_name(self.mode).to_string(), ACCENT));
        }
        let money = self.money();
        if !money.is_empty() {
            parts.push((money, ADDED));
        }
        spaced(&parts)
    }

    fn shows(&self, item: StatusItem) -> bool {
        self.config.statusline.show.contains(&item)
    }

    /// The model without its vendor (`qwen/`), which the provider and
    /// the name itself already make plain, and its effort.
    fn model_and_effort(&self) -> String {
        let name = self.model.rsplit('/').next().unwrap_or(&self.model);
        let effort = self
            .config
            .models
            .get(&self.model)
            .and_then(|options| options.reasoning_effort.as_deref());
        match effort {
            Some(effort) => format!("{name} · {effort}"),
            None => name.to_string(),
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

    /// `▃ 41%`, or the token count while the window is unknown. `~`
    /// marks an estimate made before the first answer.
    fn context_text(&self) -> String {
        let estimate = if self.tokens_estimated { "~" } else { "" };
        match self.context_percent() {
            Some(percent) => format!("{} {estimate}{percent}%", spark(percent)),
            None => format!("{estimate}{} tokens", self.prompt_tokens),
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

    /// The balance where the service reports one, else what this session
    /// spent, then any of today, month and key limit the config asks for.
    fn money(&self) -> String {
        let mut items = Vec::new();
        for item in &self.config.statusline.show {
            items.extend(self.money_item(*item));
        }
        items.join(" · ")
    }

    fn money_item(&self, item: StatusItem) -> Option<String> {
        let balance_shown = self.shows(StatusItem::Balance) && self.account.is_some();
        match item {
            // Providers other than OpenRouter and AnonRouter report no prices,
            // so a cost of $0 would mislead; it shows once something was spent.
            StatusItem::Cost if !balance_shown && self.total_cost > 0.0 => {
                Some(format!("${:.2} spent", self.total_cost))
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
                .map(|month| format!("${month:.2} month")),
            StatusItem::KeyLimit => self
                .account
                .and_then(|account| account.key_limit_left)
                .map(|left| format!("${left:.2} limit")),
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

/// Parts in their colours, two spaces apart.
fn spaced(parts: &[(String, Color)]) -> Line {
    let mut line = Line::default();
    for (index, (text, color)) in parts.iter().enumerate() {
        if index > 0 {
            line.push(GAP, Style::default());
        }
        line.push(text, Style::color(*color));
    }
    line
}

/// The line cut to `limit` columns, with an ellipsis when cut.
fn cut(line: &Line, limit: usize) -> Line {
    if display_width(&line.text()) <= limit {
        return line.clone();
    }
    let mut kept = wrap_line(line, limit.saturating_sub(1).max(1), 0).swap_remove(0);
    kept.push("…", Style::color(DIM));
    kept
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
    fn the_status_bar_keeps_the_right_side_and_cuts_the_left() {
        let config = Config::default();
        let mut ui = Ui::new(
            (80, 24),
            &config,
            "deepseek/deepseek-v4.1-flash-uncensored".to_string(),
            PathBuf::from("/x/repos/prodip"),
        );
        ui.branch = Some("main".to_string());
        ui.context_window = Some(1000);
        ui.prompt_tokens = 410;
        ui.tokens_estimated = false;
        let wide = ui.status_bar(100).text();
        assert!(
            wide.starts_with("deepseek-v4.1-flash-uncensored  openrouter  prodip ⎇ main"),
            "{wide}"
        );
        assert!(wide.ends_with("▃ 41%  auto"), "{wide}");
        assert_eq!(display_width(&wide), 100);
        let narrow = ui.status_bar(50).text();
        assert!(
            narrow.starts_with("deepseek-v4.1-flash-uncensored  open…"),
            "{narrow}"
        );
        assert!(narrow.ends_with("▃ 41%  auto"), "{narrow}");
    }
}
