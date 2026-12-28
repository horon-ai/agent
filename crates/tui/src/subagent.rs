//! The child tasks of the current session, as `BackgroundProgress` reports
//! them.
//!
//! A task child is the only background work whose display name starts with
//! `task: `; the parser keeps that label on both its progress ticks and its
//! completion. This module turns those events into one row per child, updates
//! the row in place, and removes it when the child finishes. Ordinary
//! background jobs never enter the panel.

use std::collections::VecDeque;
use std::time::Instant;

use ratatui::Frame;
use ratatui::layout::{Rect, Size};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::i18n::{self, UiKey};
use crate::look::{self, Phase};
use crate::theme::{Symbols, Theme};

/// The exact display-name prefix the agent's `task` tool gives a child.
const TASK_PREFIX: &str = "task: ";
/// Children tracked at once; the panel draws fewer rows than this.
const MAX_TASKS: usize = 32;
/// Child rows a panel draws, besides its heading.
const MAX_ROWS: usize = 6;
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
    /// When the first tick of the child arrived.
    started: Instant,
    /// When the child reported its outcome; the elapsed time stops there.
    ended: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl State {
    fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }

    fn phase(self) -> Phase {
        match self {
            Self::Queued => Phase::Queued,
            Self::Running => Phase::Running,
            Self::Done => Phase::Done,
            Self::Failed => Phase::Failed,
            Self::Cancelled => Phase::Cancelled,
        }
    }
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
        self.observe_at(session_id, task_id, label, summary, done, Instant::now());
    }

    /// [`Self::observe`] with the moment the tick arrived: the offline gallery
    /// replays children that ran for a while, so their times read as they do
    /// in a session.
    pub(crate) fn observe_at(
        &mut self,
        session_id: &str,
        task_id: &str,
        label: &str,
        summary: &str,
        done: bool,
        now: Instant,
    ) {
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
            // The row stays, marked with its outcome, while a sibling still
            // runs; the panel leaves with the last of them.
            if let Some(task) = self.tasks.iter_mut().find(|task| task.id == task_id) {
                task.state = if summary == "cancelled" {
                    State::Cancelled
                } else if summary.starts_with("failed:") {
                    State::Failed
                } else {
                    State::Done
                };
                task.current = None;
                task.ended = Some(now);
            }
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
        // A new wave of children starts the panel over: the outcomes of the
        // last wave were only kept to sit beside their still-running siblings.
        if !self.tasks.iter().any(|task| task.state.active()) {
            self.tasks.clear();
        }
        if self.tasks.len() == MAX_TASKS {
            self.tasks.pop_front();
        }
        let mut task = Task::new(task_id.to_string(), name.to_string(), now);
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

    /// Children that are queued or running.
    fn active(&self) -> usize {
        self.tasks.iter().filter(|task| task.state.active()).count()
    }

    /// Rows the panel asks for, including its heading.
    pub(crate) fn height(&self, available: u16) -> u16 {
        if self.active() == 0 || available < 2 {
            return 0;
        }
        (self.tasks.len().min(MAX_ROWS) as u16 + 1).min(available)
    }

    pub(crate) fn lines_in<'a>(
        &'a self,
        size: Size,
        theme: &'a Theme,
        symbols: Symbols,
        spin: &'static str,
        lang: horon_agent_tool_types::Language,
        now: Instant,
    ) -> impl Iterator<Item = Line<'static>> + 'a {
        let Size { width, height } = size;
        let shown = usize::from(height.saturating_sub(1));
        let active = self.active();
        let count = |state: State| self.tasks.iter().filter(|task| task.state == state).count();
        let (running, queued) = (count(State::Running), count(State::Queued));
        let hidden = self.tasks.len().saturating_sub(shown);
        let muted = Style::default().fg(theme.core.muted);
        let mut title = vec![
            Span::styled(
                i18n::ui(lang, UiKey::SubagentsHeading),
                Style::default().fg(theme.core.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("  {running} {}", i18n::ui(lang, UiKey::SubagentRunning)), muted),
        ];
        // A queued child is not at work yet, so it is counted apart.
        if queued > 0 {
            title.push(Span::styled(
                format!(
                    " {} {queued} {}",
                    symbols.separator,
                    i18n::ui(lang, UiKey::SubagentQueued)
                ),
                muted,
            ));
        }
        if hidden > 0 {
            title.push(Span::styled(
                format!(" {} {hidden} {}", symbols.separator, i18n::ui(lang, UiKey::TodosMore)),
                muted,
            ));
        }
        let title = Line::from(look::truncate_spans(title, usize::from(width), symbols.ellipsis));
        // Children still at work lead, so a crowded panel gives up outcomes
        // before it gives up work.
        let mut order: Vec<&Task> = self.tasks.iter().collect();
        order.sort_by_key(|task| !task.state.active());
        let rows = order
            .into_iter()
            .take(shown)
            .map(move |task| task.line(width, theme, symbols, spin, lang, now));
        (shown > 0 && active > 0).then_some(title).into_iter().chain(rows)
    }

    /// Draw the panel into `area`, answering whether it took any rows.
    pub(crate) fn draw_in(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        height: u16,
        paint: crate::look::Paint<'_>,
    ) -> bool {
        if height == 0 {
            return false;
        }
        let rows: Vec<_> = self
            .lines_in(
                Size::new(area.width, height),
                paint.theme,
                paint.symbols,
                paint.spin,
                paint.lang,
                Instant::now(),
            )
            .collect();
        frame.render_widget(Paragraph::new(rows), area);
        true
    }
}

impl Task {
    fn new(id: String, name: String, now: Instant) -> Self {
        Self {
            id,
            name,
            state: State::Queued,
            current: None,
            recent: VecDeque::new(),
            profile: None,
            started: now,
            ended: None,
        }
    }

    fn apply(&mut self, summary: &str) {
        // `task_body` trims the summary, so an empty profile arrives as a bare
        // `agent:`; it matches neither branch and leaves the row unchanged.
        if let Some(profile) = summary.strip_prefix("agent: ") {
            let stripped = crate::look::strip_ansi_escapes(profile);
            let profile: String = stripped.chars().filter(|c| !c.is_control()).collect();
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

    fn detail(&self, lang: horon_agent_tool_types::Language, separator: &str) -> String {
        match self.state {
            State::Queued => i18n::ui(lang, UiKey::SubagentQueued).to_string(),
            State::Done => i18n::ui(lang, UiKey::SubagentDone).to_string(),
            State::Failed => i18n::ui(lang, UiKey::SubagentFailed).to_string(),
            State::Cancelled => i18n::ui(lang, UiKey::SubagentCancelled).to_string(),
            State::Running => {
                use horon_agent_tool_types::Language as L;
                let (k_tool, k_err, k_done) = match lang {
                    L::En => ("tool", "error", "done"),
                    L::Ko => ("도구", "오류", "완료"),
                    L::Jp => ("ツール", "エラー", "完了"),
                    L::Zh => ("工具", "错误", "完成"),
                    L::Es => ("herramienta", "error", "listo"),
                };
                let mut parts = Vec::new();
                if let Some(current) = self.current.as_deref() {
                    parts.push(format!("{k_tool}: {current}"));
                }
                if let Some(recent) = self.recent.back() {
                    parts.push(if recent.error {
                        format!("{k_err}: {}", recent.name)
                    } else {
                        format!("{k_done}: {}", recent.name)
                    });
                }
                if parts.is_empty() {
                    i18n::ui(lang, UiKey::SubagentRunning).to_string()
                } else {
                    parts.join(&format!(" {separator} "))
                }
            }
        }
    }

    /// One row: the phase glyph, the name, what the child is doing, and the
    /// time it has taken against the right edge.
    fn line(
        &self,
        width: u16,
        theme: &Theme,
        symbols: Symbols,
        spin: &'static str,
        lang: horon_agent_tool_types::Language,
        now: Instant,
    ) -> Line<'static> {
        let phase = self.state.phase();
        let glyph_color = match self.state {
            State::Running => theme.core.accent,
            _ => phase.color(theme),
        };
        let muted = Style::default().fg(theme.core.muted);
        let mut left = vec![
            Span::styled(
                format!("  {} ", phase.glyph(&symbols, spin)),
                Style::default().fg(glyph_color),
            ),
            Span::styled(
                self.name.clone(),
                Style::default().fg(theme.core.text).add_modifier(Modifier::BOLD),
            ),
        ];
        if let Some(profile) = self.profile.as_deref() {
            let rendered = if symbols.separator.is_ascii() && profile.contains(" · ") {
                std::borrow::Cow::Owned(profile.replace(" · ", &format!(" {} ", symbols.separator)))
            } else {
                std::borrow::Cow::Borrowed(profile)
            };
            left.push(Span::styled(format!(" ({rendered})"), muted));
        }
        left.push(Span::styled(
            format!(" {} {}", symbols.separator, self.detail(lang, symbols.separator)),
            muted,
        ));
        let seconds = self
            .ended
            .unwrap_or(now)
            .saturating_duration_since(self.started)
            .as_secs();
        let elapsed = crate::tool_line::format_elapsed(seconds * 1000);
        look::split_row(
            left,
            vec![Span::styled(elapsed, muted)],
            usize::from(width),
            Style::default(),
            symbols.ellipsis,
        )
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
mod tests {
    use std::time::Duration;

    use horon_agent_tool_types::Language;

    use super::*;
    use crate::theme::SymbolPreset;

    fn tick(panel: &mut Subagents, name: &str, summary: &str, done: bool, at: Instant) {
        panel.observe_at("s1", name, &format!("task: {name}"), summary, done, at);
    }

    fn drawn(panel: &Subagents, height: u16, width: u16, preset: SymbolPreset, now: Instant) -> Vec<String> {
        let theme = Theme::default();
        let symbols = preset.symbols();
        panel
            .lines_in(
                Size::new(width, height),
                &theme,
                symbols,
                symbols.spinner[0],
                Language::En,
                now,
            )
            .map(|line| line.spans.iter().map(|span| span.content.as_ref()).collect())
            .collect()
    }

    /// `left` and `right` as one row `width` columns wide.
    fn aligned(left: &str, right: &str, width: usize) -> String {
        let gap = width - left.chars().count() - right.chars().count();
        format!("{left}{}{right}", " ".repeat(gap))
    }

    #[test]
    fn queued_running_done_and_failed_children_each_show_their_glyph_word_and_time() {
        let start = Instant::now();
        let mut panel = Subagents::default();
        tick(&mut panel, "alpha", "queued", false, start);
        tick(&mut panel, "beta", "running", false, start);
        tick(&mut panel, "gamma", "running", false, start);
        tick(&mut panel, "gamma", "completed", false, start + Duration::from_secs(7));
        tick(&mut panel, "delta", "running", false, start);
        tick(
            &mut panel,
            "delta",
            "failed: boom",
            false,
            start + Duration::from_secs(3),
        );
        let rows = drawn(&panel, 6, 40, SymbolPreset::Unicode, start + Duration::from_secs(12));
        assert_eq!(rows[0].trim_end(), "Subagents  1 running · 1 queued");
        assert_eq!(rows[1], aligned("  ○ alpha · queued", "12.0s", 40));
        assert_eq!(rows[2], aligned("  ⠋ beta · running", "12.0s", 40));
        assert_eq!(rows[3], aligned("  ✓ gamma · done", "7.0s", 40));
        assert_eq!(rows[4], aligned("  ✕ delta · failed", "3.0s", 40));
    }

    #[test]
    fn a_cancelled_child_and_the_ascii_preset_keep_their_words() {
        let start = Instant::now();
        let mut panel = Subagents::default();
        tick(&mut panel, "alpha", "running", false, start);
        tick(&mut panel, "beta", "running", false, start);
        tick(&mut panel, "beta", "cancelled", false, start + Duration::from_secs(1));
        let rows = drawn(&panel, 4, 40, SymbolPreset::Ascii, start + Duration::from_secs(2));
        assert_eq!(rows[1], aligned("  - alpha | running", "2.0s", 40));
        assert_eq!(rows[2], aligned("  = beta | cancelled", "1.0s", 40));
        let unicode = drawn(&panel, 4, 40, SymbolPreset::Unicode, start + Duration::from_secs(2));
        assert!(unicode[2].starts_with("  ⊠ beta"), "{unicode:?}");
    }

    #[test]
    fn the_panel_leaves_when_the_last_child_finishes_and_a_new_wave_starts_clean() {
        let start = Instant::now();
        let mut panel = Subagents::default();
        tick(&mut panel, "alpha", "running", false, start);
        assert_eq!(panel.height(10), 2);
        tick(&mut panel, "alpha", "completed", false, start);
        assert_eq!(panel.height(10), 0);
        tick(&mut panel, "beta", "running", false, start);
        let rows = drawn(&panel, 5, 40, SymbolPreset::Unicode, start);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows[1].starts_with("  ⠋ beta"), "{rows:?}");
    }

    #[test]
    fn a_long_name_is_cut_with_the_ellipsis_and_never_passes_the_pane() {
        let start = Instant::now();
        let mut panel = Subagents::default();
        tick(
            &mut panel,
            "아주아주아주아주아주긴작업자이름입니다",
            "running",
            false,
            start,
        );
        let rows = drawn(&panel, 2, 20, SymbolPreset::Unicode, start);
        // The cut leaves the row one column short of a whole wide character,
        // so it is padded to the pane's edge rather than left ragged.
        assert_eq!(rows[1], "  ⠋ 아주아주아주아… ");
        assert!(
            rows[1]
                .chars()
                .map(|c| unicode_width::UnicodeWidthChar::width(c).unwrap_or(0))
                .sum::<usize>()
                <= 20
        );
    }

    #[test]
    fn running_tool_and_recent_outcomes_preserve_english_and_localize_korean() {
        let start = Instant::now();
        let mut panel = Subagents::default();
        tick(&mut panel, "alpha", "done: ls", false, start);
        tick(&mut panel, "alpha", "tool: read", false, start);
        tick(&mut panel, "beta", "error: bash", false, start);

        let theme = Theme::default();
        let symbols = SymbolPreset::Unicode.symbols();
        let render = |lang| -> Vec<String> {
            panel
                .lines_in(Size::new(60, 4), &theme, symbols, symbols.spinner[0], lang, start)
                .map(|line| line.spans.iter().map(|span| span.content.as_ref()).collect())
                .collect()
        };

        let en = render(Language::En);
        assert!(
            en[1].contains("alpha · tool: read · done: ls"),
            "English running tool detail must stay exact: {en:?}"
        );
        assert!(
            en[2].contains("beta · error: bash"),
            "English error tool detail must stay exact: {en:?}"
        );

        let ko = render(Language::Ko);
        assert!(
            ko[1].contains("alpha · 도구: read · 완료: ls"),
            "Korean running tool detail must localize labels: {ko:?}"
        );
        assert!(
            ko[2].contains("beta · 오류: bash"),
            "Korean error tool detail must localize labels: {ko:?}"
        );
    }
}
