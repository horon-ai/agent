//! The child tasks of the current session, as `BackgroundProgress` reports
//! them.
//!
//! A task child is the only background work whose display name starts with
//! `task: `; the parser keeps that label on both its progress ticks and its
//! completion. This module turns those events into one row per child, updates
//! the row in place, and removes it when the child finishes. Ordinary
//! background jobs never enter the panel.

use std::collections::VecDeque;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::UnicodeWidthStr;

use crate::theme::{Symbols, Theme};

/// The exact display-name prefix the agent's `task` tool gives a child.
const TASK_PREFIX: &str = "task: ";
/// Children tracked at once; the panel draws fewer rows than this.
const MAX_TASKS: usize = 32;
/// Child rows a panel draws, besides its heading.
const MAX_ROWS: usize = 3;
/// Finished tools kept per child for the recent-tool column.
const MAX_RECENT: usize = 2;
/// Display cells kept of a child's `role · model · effort` profile, so a long
/// profile cannot push the child's state out of the row.
const MAX_PROFILE_CELLS: usize = 60;

#[derive(Debug, Default)]
pub(crate) struct Subagents {
    /// The session the rows describe; another session replaces them.
    session: Option<String>,
    tasks: VecDeque<Task>,
    /// Remember recent terminal IDs so a delayed tick cannot recreate a row.
    finished: VecDeque<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Task {
    id: String,
    name: String,
    state: State,
    current: Option<String>,
    recent: VecDeque<Tool>,
    /// The `role · model · effort` text of the child's `agent: ` summary.
    profile: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Queued,
    Running,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Tool {
    name: String,
    error: bool,
}

impl Subagents {
    /// Whether a background label names a task child rather than ordinary work.
    pub(crate) fn is_task_label(label: &str) -> bool {
        task_name(label).is_some()
    }

    /// Forget every child when the client moves to another session.
    pub(crate) fn reset(&mut self) {
        self.session = None;
        self.tasks.clear();
        self.finished.clear();
    }

    /// Fold one `BackgroundProgress` event into the child it names.
    ///
    /// A repeated tick updates its own row; a tick from another session starts
    /// the panel over. Labels without the task prefix are ordinary background
    /// work and are ignored here.
    pub(crate) fn observe(&mut self, session_id: &str, task_id: &str, label: &str, summary: &str, done: bool) {
        let Some(name) = task_name(label) else {
            return;
        };
        if !self.belongs(session_id) || self.finished.iter().any(|id| id == task_id) {
            return;
        }
        let summary = task_body(summary);
        // Blocking children report their outcome as a final progress tick.
        // A tool's own `done:` or `error:` still belongs to a running child.
        if done
            || matches!(summary, "completed" | "cancelled")
            || summary.starts_with("result:")
            || summary.starts_with("failed:")
        {
            self.tasks.retain(|task| task.id != task_id);
            if self.finished.len() == MAX_TASKS {
                self.finished.pop_front();
            }
            self.finished.push_back(task_id.to_string());
            return;
        }
        if let Some(task) = self.tasks.iter_mut().find(|task| task.id == task_id) {
            name.clone_into(&mut task.name);
            task.apply(summary);
            return;
        }
        if self.tasks.len() == MAX_TASKS {
            self.tasks.pop_front();
        }
        let mut task = Task::new(task_id.to_string(), name.to_string());
        task.apply(summary);
        self.tasks.push_back(task);
    }

    /// Keep the rows on one session: a different id starts them over.
    fn belongs(&mut self, session_id: &str) -> bool {
        if session_id.is_empty() {
            return false;
        }
        if self.session.as_deref() != Some(session_id) {
            self.reset();
            self.session = Some(session_id.to_string());
        }
        true
    }

    /// Rows the panel asks for, including its heading.
    pub(crate) fn height(&self, available: u16) -> u16 {
        if self.tasks.is_empty() || available < 2 {
            return 0;
        }
        (self.tasks.len().min(MAX_ROWS) as u16 + 1).min(available)
    }

    /// The heading and up to `height - 1` active child rows.
    #[cfg(test)]
    pub(crate) fn lines<'a>(
        &'a self,
        height: u16,
        width: u16,
        theme: &'a Theme,
        symbols: Symbols,
    ) -> impl Iterator<Item = Line<'static>> + 'a {
        self.lines_in(height, width, theme, symbols, horon_agent_tool_types::Language::En)
    }

    pub(crate) fn lines_in<'a>(
        &'a self,
        height: u16,
        width: u16,
        theme: &'a Theme,
        symbols: Symbols,
        lang: horon_agent_tool_types::Language,
    ) -> impl Iterator<Item = Line<'static>> + 'a {
        let shown = usize::from(height.saturating_sub(1));
        let running = self.tasks.len();
        let hidden = running.saturating_sub(shown);
        let title = crate::tool_line::truncate_cells(&Self::title_in(lang, running, hidden), usize::from(width));
        let title = Line::from(Span::styled(
            title,
            Style::default().fg(theme.core.accent).add_modifier(Modifier::BOLD),
        ));
        let rows = self
            .tasks
            .iter()
            .take(shown)
            .map(move |task| task.line(width, theme, symbols, lang));
        (shown > 0 && running > 0).then_some(title).into_iter().chain(rows)
    }

    /// Draw the panel into `area`, answering whether it took any rows.
    pub(crate) fn draw_in(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        height: u16,
        theme: &Theme,
        symbols: Symbols,
        lang: horon_agent_tool_types::Language,
    ) -> bool {
        if height == 0 {
            return false;
        }
        let rows: Vec<_> = self.lines_in(height, area.width, theme, symbols, lang).collect();
        frame.render_widget(Paragraph::new(rows), area);
        true
    }

    fn title_in(lang: horon_agent_tool_types::Language, running: usize, hidden: usize) -> String {
        use crate::i18n::{self, UiKey};
        let mut title = format!(
            "{}  {running} {}",
            i18n::ui(lang, UiKey::SubagentsHeading),
            i18n::ui(lang, UiKey::SubagentRunning)
        );
        if hidden > 0 {
            title.push_str(&format!(" · {hidden} {}", i18n::ui(lang, UiKey::TodosMore)));
        }
        title
    }
}

impl Task {
    fn new(id: String, name: String) -> Self {
        Self {
            id,
            name,
            state: State::Queued,
            current: None,
            recent: VecDeque::new(),
            profile: None,
        }
    }

    fn apply(&mut self, summary: &str) {
        // `task_body` trims the summary, so an empty profile arrives as a bare
        // `agent:`; it matches neither branch and leaves the row unchanged.
        if let Some(profile) = summary.strip_prefix("agent: ") {
            let profile: String = profile.chars().filter(|c| !c.is_control()).collect();
            let profile = profile.trim();
            if !profile.is_empty() {
                self.profile = Some(crate::tool_line::truncate_cells(profile, MAX_PROFILE_CELLS));
            }
            return;
        }
        if summary == "queued" {
            self.state = State::Queued;
            return;
        }
        if summary == "running" {
            self.state = State::Running;
            return;
        }
        if let Some(tool) = summary.strip_prefix("tool: ") {
            let tool = tool.trim();
            if !tool.is_empty() {
                self.current = Some(tool.to_string());
                self.state = State::Running;
            }
            return;
        }
        if let Some(tool) = summary.strip_prefix("done: ") {
            self.remember(tool, false);
            self.state = State::Running;
            return;
        }
        if let Some(tool) = summary.strip_prefix("error: ") {
            self.remember(tool, true);
            self.state = State::Running;
        }
    }

    /// Keep one finished tool, dropping the current marker when it matches.
    fn remember(&mut self, tool: &str, error: bool) {
        let name = tool.trim();
        if name.is_empty() {
            return;
        }
        if self.current.as_deref() == Some(name) {
            self.current = None;
        }
        if self.recent.len() == MAX_RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(Tool {
            name: name.to_string(),
            error,
        });
    }

    fn detail(&self, lang: horon_agent_tool_types::Language) -> String {
        use crate::i18n::{self, UiKey};
        match self.state {
            State::Queued => i18n::ui(lang, UiKey::SubagentQueued).to_string(),
            State::Running => {
                let mut parts = Vec::new();
                if let Some(current) = self.current.as_deref() {
                    parts.push(format!("tool: {current}"));
                }
                if let Some(recent) = self.recent.back() {
                    parts.push(if recent.error {
                        format!("error: {}", recent.name)
                    } else {
                        format!("done: {}", recent.name)
                    });
                }
                if parts.is_empty() {
                    i18n::ui(lang, UiKey::SubagentRunning).to_string()
                } else {
                    parts.join(" · ")
                }
            }
        }
    }

    fn line(
        &self,
        width: u16,
        theme: &Theme,
        symbols: Symbols,
        lang: horon_agent_tool_types::Language,
    ) -> Line<'static> {
        let (glyph, glyph_style, text_style) = match self.state {
            State::Queued => (
                symbols.bullet,
                Style::default().fg(theme.core.muted),
                Style::default().fg(theme.core.muted),
            ),
            State::Running => (
                symbols.tool_running,
                Style::default().fg(theme.core.accent),
                Style::default().fg(theme.core.text),
            ),
        };
        let prefix = format!("  {glyph} ");
        let name = match self.profile.as_deref() {
            Some(profile) => format!("{} ({profile})", self.name),
            None => self.name.clone(),
        };
        let body = format!("{name} · {}", self.detail(lang));
        let available = usize::from(width).saturating_sub(prefix.width());
        let body = if available == 0 {
            String::new()
        } else {
            crate::tool_line::truncate_cells(&body, available)
        };
        Line::from(vec![Span::styled(prefix, glyph_style), Span::styled(body, text_style)])
    }
}

fn task_name(label: &str) -> Option<&str> {
    label
        .strip_prefix(TASK_PREFIX)
        .map(str::trim)
        .filter(|name| !name.is_empty())
}

/// Drop a leading progress percentage the daemon may put before the form.
fn task_body(summary: &str) -> &str {
    let summary = summary.trim();
    if let Some((head, rest)) = summary.split_once(" · ") {
        let head = head.trim();
        let number = head.strip_suffix('%').unwrap_or(head);
        if !number.is_empty() && number.parse::<f32>().is_ok() {
            return rest.trim();
        }
    }
    summary
}

#[cfg(test)]
#[path = "subagent_tests.rs"]
mod tests;
