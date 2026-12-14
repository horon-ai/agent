//! The child tasks of the current session, as `BackgroundProgress` reports
//! them.
//!
//! A task child is the only background work whose display name starts with
//! `task: `; the parser keeps that label on both its progress ticks and its
//! completion. This module turns those events into one row per child, updates
//! the row in place, and keeps a finished child's result on screen after its
//! turn ends. Ordinary background jobs never enter the panel.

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

#[derive(Debug, Default)]
pub(crate) struct Subagents {
    /// The session the rows describe; another session replaces them.
    session: Option<String>,
    tasks: VecDeque<Task>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Task {
    id: String,
    name: String,
    state: State,
    current: Option<String>,
    recent: VecDeque<Tool>,
    result: Option<String>,
    failure: Option<String>,
    finished: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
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
        if !self.belongs(session_id) {
            return;
        }
        if let Some(task) = self.tasks.iter_mut().find(|task| task.id == task_id) {
            task.name = name.to_string();
            task.update(summary, done);
            return;
        }
        if self.tasks.len() == MAX_TASKS {
            if let Some(index) = self.tasks.iter().position(|task| task.finished) {
                self.tasks.remove(index);
            } else {
                self.tasks.pop_front();
            }
        }
        let mut task = Task::new(task_id.to_string(), name.to_string());
        task.update(summary, done);
        self.tasks.push_back(task);
    }

    /// Keep the rows on one session: a different id starts them over.
    fn belongs(&mut self, session_id: &str) -> bool {
        if session_id.is_empty() {
            return false;
        }
        if self.session.as_deref() != Some(session_id) {
            self.tasks.clear();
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

    /// The heading and up to `height - 1` child rows.
    ///
    /// Running children are drawn before finished ones, and the newest
    /// finished rows fill any space left, so a result stays readable while
    /// newer children keep arriving.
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
        let selected = self.select(shown);
        let hidden = self.tasks.len().saturating_sub(selected.len());
        let running = self.tasks.iter().filter(|task| !task.finished).count();
        let finished = self.tasks.len().saturating_sub(running);
        let title =
            crate::tool_line::truncate_cells(&Self::title_in(lang, running, finished, hidden), usize::from(width));
        let title = Line::from(Span::styled(
            title,
            Style::default().fg(theme.core.accent).add_modifier(Modifier::BOLD),
        ));
        let rows = selected
            .into_iter()
            .map(move |task| task.line(width, theme, symbols, lang));
        std::iter::once(title).chain(rows)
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

    /// The rows that fit: running children first, then the newest finished.
    fn select(&self, shown: usize) -> Vec<&Task> {
        let mut selected = Vec::with_capacity(shown.min(self.tasks.len()));
        for task in self.tasks.iter().filter(|task| !task.finished) {
            if selected.len() == shown {
                return selected;
            }
            selected.push(task);
        }
        let running = selected.len();
        selected.extend(
            self.tasks
                .iter()
                .rev()
                .filter(|task| task.finished)
                .take(shown.saturating_sub(running)),
        );
        selected[running..].reverse();
        selected
    }

    fn title_in(lang: horon_agent_tool_types::Language, running: usize, finished: usize, hidden: usize) -> String {
        use crate::i18n::{self, UiKey};
        let mut title = format!("{}  ", i18n::ui(lang, UiKey::SubagentsHeading));
        if running > 0 {
            title.push_str(&format!("{running} {}", i18n::ui(lang, UiKey::SubagentRunning)));
        }
        if finished > 0 {
            if running > 0 {
                title.push_str(" · ");
            }
            title.push_str(&format!("{finished} {}", i18n::ui(lang, UiKey::SubagentDone)));
        }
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
            result: None,
            failure: None,
            finished: false,
        }
    }

    /// Apply one event. `result`, `failed` and `cancelled` end the row even
    /// when no completion follows (synchronous waits and cancellation); an
    /// asynchronous child's `done` is the same terminal state. A finished row
    /// ignores later progress without erasing a failure or cancel.
    fn update(&mut self, summary: &str, done: bool) {
        if done {
            if !matches!(self.state, State::Failed | State::Cancelled) {
                self.apply(summary);
            }
            self.finished = true;
            self.current = None;
            if !matches!(self.state, State::Failed | State::Cancelled | State::Completed) {
                self.state = State::Completed;
            }
        } else if !self.finished {
            self.apply(summary);
        }
    }

    fn apply(&mut self, summary: &str) {
        let summary = task_body(summary);
        if summary == "cancelled" {
            self.state = State::Cancelled;
            self.finished = true;
            self.current = None;
            return;
        }
        if summary == "completed" {
            self.state = State::Completed;
            self.finished = true;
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
            return;
        }
        if let Some(result) = summary.strip_prefix("result: ") {
            let result = result.trim();
            if !result.is_empty() {
                self.result = Some(result.to_string());
            }
            self.state = State::Completed;
            self.finished = true;
            self.current = None;
            return;
        }
        if let Some(reason) = summary.strip_prefix("failed: ") {
            let reason = reason.trim();
            self.failure = Some(if reason.is_empty() {
                "task failed".to_string()
            } else {
                reason.to_string()
            });
            self.state = State::Failed;
            self.finished = true;
            self.current = None;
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
                if let Some(result) = self.result.as_deref() {
                    parts.push(format!("result: {result}"));
                }
                if parts.is_empty() {
                    i18n::ui(lang, UiKey::SubagentRunning).to_string()
                } else {
                    parts.join(" · ")
                }
            }
            State::Completed => self
                .result
                .as_deref()
                .map(|result| format!("result: {result}"))
                .unwrap_or_else(|| i18n::ui(lang, UiKey::SubagentDone).to_string()),
            State::Failed => format!(
                "{}: {}",
                i18n::ui(lang, UiKey::SubagentFailed),
                self.failure.as_deref().unwrap_or("task failed")
            ),
            State::Cancelled => i18n::ui(lang, UiKey::SubagentCancelled).to_string(),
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
            State::Completed => (
                symbols.tool_done,
                Style::default().fg(theme.core.success),
                Style::default().fg(theme.core.text),
            ),
            State::Failed => (
                symbols.tool_error,
                Style::default().fg(theme.core.error),
                Style::default().fg(theme.core.error),
            ),
            State::Cancelled => (
                symbols.tool_error,
                Style::default().fg(theme.core.muted),
                Style::default().fg(theme.core.muted),
            ),
        };
        let prefix = format!("  {glyph} ");
        let body = format!("{} · {}", self.name, self.detail(lang));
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
