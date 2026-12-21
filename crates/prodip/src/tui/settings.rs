//! The `/config` panel: settings in a list, changed with Enter or Space and
//! saved at once to the user's config file, as in Claude Code's `/config`.

use prodip_core::Result;
use prodip_core::config::{self, Config, StatusItem, Value};

use super::text::{ACCENT, DIM, Line, Style};
use super::theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Setting {
    /// Opens the model list rather than changing in place.
    BackgroundModel,
    AutoCompact,
    CompactAt,
    SandboxNetwork,
    Status(StatusItem),
}

/// The share of the context window that triggers compaction cycles through these.
const COMPACT_STEPS: [u8; 7] = [30, 40, 50, 60, 70, 80, 90];

#[derive(Debug, Default)]
pub struct Panel {
    cursor: usize,
}

impl Panel {
    pub fn up(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn down(&mut self) {
        self.cursor = (self.cursor + 1).min(settings().len() - 1);
    }

    pub fn lines(&self, config: &Config) -> Vec<Line> {
        let mut lines = vec![
            Line::styled("Settings", Style::color(ACCENT).bold()),
            Line::styled(
                "↑↓ move · Enter or Space changes · Esc closes · saved at once",
                Style::color(DIM),
            ),
        ];
        for (index, setting) in settings().into_iter().enumerate() {
            let text = format!("{:<30} {}", label(setting), value(setting, config));
            if index == self.cursor {
                let tint = theme::selected();
                let mut line = Line::styled("› ", Style::color(ACCENT).bold().tinted(tint));
                line.push(&text, Style::default().tinted(tint));
                lines.push(line.tinted(tint));
            } else {
                lines.push(Line::plain(&format!("  {text}")));
            }
        }
        lines
    }

    /// Whether the setting under the cursor is chosen from the model list.
    pub fn picks_background_model(&self) -> bool {
        settings()[self.cursor] == Setting::BackgroundModel
    }

    /// Changes the setting under the cursor in `config` and saves it.
    ///
    /// # Errors
    /// Fails when the config file cannot be written.
    pub fn change(&self, config: &mut Config) -> Result<()> {
        match settings()[self.cursor] {
            Setting::BackgroundModel => Ok(()),
            Setting::AutoCompact => {
                config.compact.auto = !config.compact.auto;
                config::set_user_value("compact.auto", Value::Boolean(config.compact.auto))
            }
            Setting::CompactAt => {
                config.compact.at_percent = next_step(config.compact.at_percent);
                let percent = i64::from(config.compact.at_percent);
                config::set_user_value("compact.at_percent", Value::Integer(percent))
            }
            Setting::SandboxNetwork => {
                config.sandbox.network = !config.sandbox.network;
                config::set_user_value("sandbox.network", Value::Boolean(config.sandbox.network))
            }
            Setting::Status(item) => toggle_status_item(item, config),
        }
    }
}

fn settings() -> Vec<Setting> {
    let mut all = vec![
        Setting::BackgroundModel,
        Setting::AutoCompact,
        Setting::CompactAt,
        Setting::SandboxNetwork,
    ];
    all.extend(StatusItem::ALL.map(Setting::Status));
    all
}

fn label(setting: Setting) -> String {
    match setting {
        Setting::BackgroundModel => "Model for titles and summaries".to_string(),
        Setting::AutoCompact => "Auto-compact".to_string(),
        Setting::CompactAt => "Auto-compact at".to_string(),
        Setting::SandboxNetwork => "Network inside the sandbox".to_string(),
        Setting::Status(item) => format!("Status line: {}", item.name()),
    }
}

fn value(setting: Setting, config: &Config) -> String {
    let on_off = |on: bool| if on { "on" } else { "off" }.to_string();
    match setting {
        Setting::BackgroundModel => config.background_model.clone(),
        Setting::AutoCompact => on_off(config.compact.auto),
        Setting::CompactAt => format!("{}% of the context window", config.compact.at_percent),
        Setting::SandboxNetwork => on_off(config.sandbox.network),
        Setting::Status(item) => on_off(config.statusline.show.contains(&item)),
    }
}

fn next_step(percent: u8) -> u8 {
    COMPACT_STEPS
        .into_iter()
        .find(|step| *step > percent)
        .unwrap_or(COMPACT_STEPS[0])
}

/// Shows or hides the item, keeping the order of `StatusItem::ALL`.
fn toggle_status_item(item: StatusItem, config: &mut Config) -> Result<()> {
    let shown = config.statusline.show.contains(&item);
    let show: Vec<StatusItem> = StatusItem::ALL
        .into_iter()
        .filter(|candidate| {
            let was_shown = config.statusline.show.contains(candidate);
            if *candidate == item {
                !shown
            } else {
                was_shown
            }
        })
        .collect();
    let names = show
        .iter()
        .map(|item| Value::String(item.name().to_string()))
        .collect();
    config.statusline.show = show;
    config::set_user_value("statusline.show", Value::Array(names))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_compaction_threshold_cycles_through_its_steps() {
        assert_eq!(next_step(50), 60);
        assert_eq!(next_step(90), 30);
        assert_eq!(next_step(45), 50);
    }
}
