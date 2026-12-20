//! The `/agents` (Ctrl+A) and `/sessions` dashboards. Each opens as a list
//! over the conversation; Enter widens it to the whole window, the list on
//! the left and the chosen one's live work on the right.

use prodip_core::peers::{PeerApproval, PeerRequest, PeerState, PeerStatus};

use super::agents::Subagent;
use super::keys::Action;
use super::sessions::Peers;
use super::text::{
    ACCENT, ADDED, BORDER, CLAY, DIM, Line, SELECTED_BACKGROUND, Style, display_width, wrap_line,
};
use super::view::Ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Board {
    Agents,
    Sessions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dashboard {
    pub board: Board,
    pub selected: usize,
    /// The whole window, or a list over the conversation.
    pub full: bool,
}

/// Opens a board; the sessions board starts reading the chosen one's work.
pub fn open(ui: &mut Ui, peers: &Peers, board: Board, selected: usize) {
    ui.dashboard = Some(Dashboard {
        board,
        selected,
        full: false,
    });
    watch_selected(ui, peers);
}

/// Keys while a board is open; true when the key was used. Letters act
/// only while the input is empty, so a message can still be typed.
pub fn on_key(ui: &mut Ui, peers: &Peers, action: Action) -> bool {
    match action {
        Action::ShowAgents => {
            open(ui, peers, Board::Agents, 0);
            return true;
        }
        Action::ShowWaitingSession => {
            let waiting = ui
                .other_sessions
                .iter()
                .position(|session| session.state == PeerState::Waiting);
            open(ui, peers, Board::Sessions, waiting.unwrap_or(0));
            return true;
        }
        _ => {}
    }
    let Some(dashboard) = ui.dashboard.as_mut() else {
        return false;
    };
    let count = match dashboard.board {
        Board::Agents => ui.subagents.len(),
        Board::Sessions => ui.other_sessions.len(),
    };
    match action {
        Action::Escape => ui.dashboard = None,
        Action::HistoryBack => dashboard.selected = dashboard.selected.saturating_sub(1),
        Action::HistoryForward => {
            dashboard.selected = (dashboard.selected + 1).min(count.saturating_sub(1));
        }
        Action::Submit if ui.editor.is_empty() => dashboard.full = !dashboard.full,
        Action::Submit if dashboard.board == Board::Sessions => message_selected(ui, peers),
        Action::Insert(letter) if ui.editor.is_empty() && dashboard.board == Board::Sessions => {
            return act_on_selected(ui, peers, letter);
        }
        _ => return false,
    }
    watch_selected(ui, peers);
    true
}

fn selected_session(ui: &Ui) -> Option<&PeerStatus> {
    let dashboard = ui.dashboard?;
    ui.other_sessions.get(dashboard.selected)
}

fn watch_selected(ui: &mut Ui, peers: &Peers) {
    let pid = selected_session(ui).map(|session| session.pid);
    if ui.watched_session != pid {
        ui.watched_tail.clear();
    }
    ui.watched_session = pid;
    peers.watch(pid);
}

/// `y` and `n` answer the session's question, `x` stops its run.
fn act_on_selected(ui: &mut Ui, peers: &Peers, letter: char) -> bool {
    let Some(session) = selected_session(ui) else {
        return false;
    };
    let (request, done) = match letter {
        'y' => (
            PeerRequest::Answer {
                approval: PeerApproval::Once,
            },
            "Allowed",
        ),
        'n' => (
            PeerRequest::Answer {
                approval: PeerApproval::Deny,
            },
            "Denied",
        ),
        'x' => (PeerRequest::Stop, "Stopped its run"),
        _ => return false,
    };
    peers.send(session.pid, request, done.to_string());
    true
}

fn message_selected(ui: &mut Ui, peers: &Peers) {
    let Some(session) = selected_session(ui) else {
        return;
    };
    let from = ui.title.clone().unwrap_or_else(|| ui.folder.clone());
    let request = PeerRequest::Message {
        from,
        text: ui.editor.text().to_string(),
    };
    peers.send(session.pid, request, "Message sent".to_string());
    ui.editor.clear();
}

impl Ui {
    /// The board as a list over the conversation, with its keys.
    pub(super) fn dashboard_list(&self, dashboard: Dashboard, columns: usize) -> Vec<Line> {
        let mut lines = vec![self.dashboard_title(dashboard.board)];
        lines.extend(self.list_lines(dashboard));
        lines.push(Line::styled(&keys_help(dashboard.board), Style::color(DIM)));
        lines.iter().map(|line| first_row(line, columns)).collect()
    }

    /// The board in place of the conversation: the list, and beside it the
    /// chosen one's work.
    pub(super) fn dashboard_window(
        &mut self,
        dashboard: Dashboard,
        columns: usize,
        rows: usize,
    ) -> Vec<Line> {
        let list_width = (columns / 3).clamp(20, 40);
        let detail_width = columns.saturating_sub(list_width + 2);
        let body = rows.saturating_sub(3);
        let list = self.list_lines(dashboard);
        let detail = match dashboard.board {
            Board::Agents => self
                .subagents
                .get_mut(dashboard.selected)
                .map(|subagent| agent_detail(subagent, detail_width, body))
                .unwrap_or_default(),
            Board::Sessions => self.session_detail(dashboard, detail_width, body),
        };
        let mut lines = vec![self.dashboard_title(dashboard.board), Line::default()];
        for row in 0..body {
            let mut line = padded(list.get(row), list_width);
            line.push("│ ", Style::color(DIM));
            if let Some(right) = detail.get(row) {
                line.spans.extend(first_row(right, detail_width).spans);
            }
            lines.push(line);
        }
        lines.push(Line::styled(&keys_help(dashboard.board), Style::color(DIM)));
        lines
    }

    fn dashboard_title(&self, board: Board) -> Line {
        let (name, summary) = match board {
            Board::Agents => {
                let running = super::agents::running(self);
                let done = self.subagents.len() - running;
                ("agents", format!("{running} running · {done} done"))
            }
            Board::Sessions => {
                let waiting = self.sessions_in(PeerState::Waiting);
                let working = self.sessions_in(PeerState::Working);
                let count = self.other_sessions.len();
                (
                    "sessions",
                    format!("{count} others · {working} working · {waiting} waiting for you"),
                )
            }
        };
        let mut title = Line::styled(&format!("Prodip · {name}   "), Style::color(ACCENT).bold());
        title.push(&summary, Style::color(DIM));
        title
    }

    pub(super) fn sessions_in(&self, state: PeerState) -> usize {
        self.other_sessions
            .iter()
            .filter(|session| session.state == state)
            .count()
    }

    fn list_lines(&self, dashboard: Dashboard) -> Vec<Line> {
        let rows: Vec<(&str, String)> = match dashboard.board {
            Board::Agents => self
                .subagents
                .iter()
                .map(|subagent| {
                    let mark = if subagent.finished { "✓" } else { "◐" };
                    let label = format!("{}  {}", subagent.name, first_line(&subagent.task));
                    (mark, label)
                })
                .collect(),
            Board::Sessions => self
                .other_sessions
                .iter()
                .map(|session| (state_mark(session.state), session_label(session)))
                .collect(),
        };
        if rows.is_empty() {
            let empty = match dashboard.board {
                Board::Agents => "No subagents in this session yet.",
                Board::Sessions => "No other Prodip session is running.",
            };
            return vec![Line::styled(empty, Style::color(DIM))];
        }
        rows.into_iter()
            .enumerate()
            .map(|(index, (mark, label))| list_row(mark, &label, index == dashboard.selected))
            .collect()
    }

    fn session_detail(&self, dashboard: Dashboard, width: usize, room: usize) -> Vec<Line> {
        let Some(session) = self.other_sessions.get(dashboard.selected) else {
            return Vec::new();
        };
        let mut parts = vec![session.project.clone()];
        if !session.title.is_empty() {
            parts.push(session.title.clone());
        }
        parts.push(session.model.clone());
        parts.push(format!("${:.2}", session.cost_usd));
        let header = parts.join(" · ");
        let mut lines = vec![Line::styled(&header, Style::color(ACCENT))];
        if !session.branch.is_empty() {
            lines.push(Line::styled(
                &format!("⎇ {}", session.branch),
                Style::color(BORDER),
            ));
        }
        let tail: Vec<Line> = self
            .watched_tail
            .lines()
            .flat_map(|text| wrap_line(&Line::plain(text), width, 2))
            .collect();
        let question_rows = usize::from(session.state == PeerState::Waiting) * 2;
        let room = room.saturating_sub(lines.len() + question_rows);
        lines.extend(tail.iter().skip(tail.len().saturating_sub(room)).cloned());
        if session.state == PeerState::Waiting {
            lines.push(Line::default());
            let question = format!("? {}   [y] allow · [n] deny", session.detail);
            lines.push(Line::styled(&question, Style::color(ACCENT).bold()));
        }
        lines
    }
}

fn agent_detail(subagent: &mut Subagent, width: usize, room: usize) -> Vec<Line> {
    let header = format!(
        "{} · {} · ${:.2}",
        subagent.name, subagent.model, subagent.cost
    );
    let mut lines = vec![Line::styled(&header, Style::color(ACCENT))];
    lines.extend(wrap_line(
        &Line::styled(&subagent.task, Style::color(CLAY)),
        width,
        0,
    ));
    lines.push(Line::default());
    let room = room.saturating_sub(lines.len());
    let (work, _) = subagent.transcript.visible(width, 0, room);
    lines.extend(work);
    lines
}

fn keys_help(board: Board) -> String {
    match board {
        Board::Agents => "↑↓ choose · Enter widens or narrows · Esc closes".to_string(),
        Board::Sessions => {
            "↑↓ choose · Enter widens · y/n answer its question · x stops its run · \
                            type and Enter messages it · Esc closes"
                .to_string()
        }
    }
}

fn state_mark(state: PeerState) -> &'static str {
    match state {
        PeerState::Working => "◐",
        PeerState::Waiting => "?",
        PeerState::Idle => "·",
    }
}

/// `prodip  Add login providers  $0.21`.
fn session_label(session: &PeerStatus) -> String {
    let folder = session.project.rsplit('/').next().unwrap_or_default();
    let title = if session.title.is_empty() {
        "(no title yet)"
    } else {
        &session.title
    };
    format!("{folder}  {title}  ${:.2}", session.cost_usd)
}

fn list_row(mark: &str, label: &str, selected: bool) -> Line {
    let color = match mark {
        "◐" => ADDED,
        "?" => ACCENT,
        _ => DIM,
    };
    let mut style = Style::default();
    let mut mark_style = Style::color(color);
    if selected {
        style = style.on(SELECTED_BACKGROUND);
        mark_style = mark_style.on(SELECTED_BACKGROUND);
    }
    let pointer = if selected { "› " } else { "  " };
    let mut line = Line::styled(pointer, Style::color(ACCENT));
    line.push(&format!("{mark} "), mark_style);
    line.push(label, style);
    line
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

/// The part of `line` that fits in one row of `width` columns.
fn first_row(line: &Line, width: usize) -> Line {
    wrap_line(line, width, 0).swap_remove(0)
}

/// `line` cut or filled with spaces to exactly `width` columns.
fn padded(line: Option<&Line>, width: usize) -> Line {
    let mut fitted = line.map_or_else(Line::default, |line| first_row(line, width));
    let used = display_width(&fitted.text());
    fitted.push(&" ".repeat(width.saturating_sub(used)), Style::default());
    fitted
}
