//! The side-question screen: one question asked of a read-only child of the
//! conversation, and the answer as it arrives.
//!
//! It is drawn over the transcript and owns the keyboard while it is open, but
//! it changes nothing underneath: closing it reveals the conversation exactly as
//! it was, and `enter` moves the client to the stored child instead, which is
//! how an answer is read in full or revisited later.
//!
//! The overlay is a pure state machine. The bridge hands it text, progress and a
//! final answer; the keys it understands are only leave and open, plus scrolling
//! so a long answer is readable without leaving.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use std::borrow::Cow;

use super::frame;
use crate::i18n::{self, ScreenKey};
use crate::look;
use crate::theme::{Symbols, Theme};
use crate::wrap::wrap_indented;

/// Narrowest pane the panel is drawn in; below it the overlay says where it is.
const MIN_WIDTH: u16 = 18;
/// Shortest pane the panel is drawn in.
const MIN_HEIGHT: u16 = 8;
/// Columns a wrapped question keeps on its continuation rows.
const QUESTION_INDENT: usize = 3;
/// Lines of notice the panel shows above the footer.
const NOTICE_ROWS: usize = 3;

/// What the side turn has done so far.
#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    /// The fork has not answered with its id yet.
    Starting,
    /// The child exists and its turn is running.
    Answering,
    /// The answer is complete.
    Done,
    /// The question could not be started or answered.
    Failed(String),
}

/// What a key on the overlay asks the client to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The key was consumed here.
    Handled,
    /// Leave the overlay; the conversation underneath is shown again.
    Closed,
    /// Move the client to this stored session.
    Open(String),
}

struct QuestionWrapCache {
    width: u16,
    accent: Color,
    text: Color,
    lines: Vec<Line<'static>>,
}

struct AnswerWrapCache {
    width: u16,
    text_color: Color,
    muted_color: Color,
    placeholder_kind: u16,
    rendered_rev: u64,
    committed_bytes: usize,
    committed_rows: usize,
    has_placeholder: bool,
    rows: Vec<Line<'static>>,
}

impl Default for AnswerWrapCache {
    fn default() -> Self {
        Self {
            width: 0,
            text_color: Color::Reset,
            muted_color: Color::Reset,
            placeholder_kind: u16::MAX,
            rendered_rev: u64::MAX,
            committed_bytes: 0,
            committed_rows: 0,
            has_placeholder: false,
            rows: Vec::new(),
        }
    }
}

/// One side question, as the screen shows it.
pub struct SideOverlay {
    /// The client's own id for this question.
    ///
    /// Deliveries carry it back, so a thread left running by a question the
    /// reader closed cannot write into a later one.
    id: u64,
    question: String,
    /// The stored message the child stops before, when one was chosen.
    boundary: Option<String>,
    session_id: Option<String>,
    state: State,
    /// The answer, streamed and then replaced by the stored one.
    answer: String,
    answer_rev: u64,
    /// What the child is doing now, on one line.
    progress: Option<String>,
    /// Refusals and stops worth keeping in view.
    notices: Vec<String>,
    /// The top row of the answer when the reader scrolled away from its end.
    held: Option<usize>,
    /// Rows the answer wrapped to in the last frame.
    rows: usize,
    /// Height the answer had in the last frame.
    height: usize,
    question_cache: Option<QuestionWrapCache>,
    answer_cache: AnswerWrapCache,
    /// The language the screen's own words are drawn in.
    lang: horon_agent_tool_types::Language,
    /// The glyph the working states turn on this frame; empty until the caller
    /// has one, when the preset's first spinner frame stands in.
    spin: &'static str,
}

impl SideOverlay {
    /// A question that has just been sent to the bridge.
    pub fn starting(id: u64, question: String, boundary: Option<String>) -> Self {
        Self {
            id,
            question,
            boundary,
            session_id: None,
            state: State::Starting,
            answer: String::new(),
            answer_rev: 0,
            progress: None,
            notices: Vec::new(),
            held: None,
            rows: 0,
            height: 0,
            question_cache: None,
            answer_cache: AnswerWrapCache::default(),
            lang: horon_agent_tool_types::Language::En,
            spin: "",
        }
    }

    /// Set the language the screen's own words are drawn in.
    pub fn set_language(&mut self, lang: horon_agent_tool_types::Language) {
        self.lang = lang;
    }

    /// Set the glyph the starting and answering states turn on for the frame
    /// about to be drawn.
    pub fn set_spin(&mut self, spin: &'static str) {
        self.spin = spin;
    }

    /// The child exists; its id is what `enter` opens.
    pub fn started(&mut self, session_id: String) {
        self.session_id = Some(session_id);
        self.state = State::Answering;
    }

    /// Extend the answer without invalidating its already wrapped prefix.
    pub fn append(&mut self, text: &str) {
        if !text.is_empty() && matches!(&self.state, State::Starting | State::Answering) {
            self.answer.push_str(text);
            self.answer_rev = self.answer_rev.wrapping_add(1);
        }
    }

    /// The answer as the child's stream has built it so far.
    pub fn stream(&mut self, answer: String) {
        if matches!(&self.state, State::Starting | State::Answering) {
            if self.answer == answer {
                return;
            }
            if !answer.starts_with(&self.answer) {
                self.answer_cache.committed_bytes = 0;
                self.answer_cache.committed_rows = 0;
                self.answer_cache.rows.clear();
            }
            self.answer = answer;
            self.answer_rev = self.answer_rev.wrapping_add(1);
        }
    }

    /// What the child is doing now.
    pub fn progress(&mut self, line: String) {
        if matches!(&self.state, State::Starting | State::Answering) {
            self.progress = Some(line);
        }
    }

    /// Something about the turn to keep in view.
    pub fn notice(&mut self, line: String) {
        self.notices.push(line);
    }

    /// The turn ended; the stored answer is authoritative over the stream.
    pub fn done(&mut self, answer: String) {
        if !answer.trim().is_empty() && self.answer != answer {
            if !answer.starts_with(&self.answer) {
                self.answer_cache.committed_bytes = 0;
                self.answer_cache.committed_rows = 0;
                self.answer_cache.rows.clear();
            }
            self.answer = answer;
            self.answer_rev = self.answer_rev.wrapping_add(1);
        }
        self.state = State::Done;
        self.progress = None;
    }

    /// The question could not be started or answered.
    pub fn failed(&mut self, message: String) {
        self.state = State::Failed(message);
        self.progress = None;
    }

    /// The client's id for this question.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The question as it was asked.
    pub fn question(&self) -> &str {
        &self.question
    }

    /// The stored message the child stops before, when one was chosen.
    pub fn boundary(&self) -> Option<&str> {
        self.boundary.as_deref()
    }

    /// The child's stored id, once the fork answered.
    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// The answer as it stands: streamed, or the stored one after the turn.
    pub fn answer(&self) -> &str {
        &self.answer
    }

    /// The refusals and stops recorded for this question.
    pub fn notices(&self) -> &[String] {
        &self.notices
    }

    /// Whether the turn finished.
    pub fn is_done(&self) -> bool {
        self.state == State::Done
    }

    /// The failure that ended the question, when there was one.
    pub fn failure(&self) -> Option<&str> {
        match &self.state {
            State::Failed(message) => Some(message.as_str()),
            _ => None,
        }
    }

    /// The line printed under the question.
    fn status_line(&self) -> Cow<'_, str> {
        match &self.state {
            State::Starting => Cow::Borrowed(i18n::screen(self.lang, ScreenKey::SideStarting)),
            State::Answering => self
                .progress
                .as_deref()
                .map(Cow::Borrowed)
                .unwrap_or(Cow::Borrowed(i18n::screen(self.lang, ScreenKey::SideAnswering))),
            State::Done => Cow::Borrowed(i18n::screen(self.lang, ScreenKey::SideDone)),
            State::Failed(message) => i18n::command_failure(self.lang, message.as_str()),
        }
    }

    /// The glyph before the status line and its style: the turning mark while
    /// the child works, a tick when it is done, the failure mark when it is not.
    fn status_mark(&self, theme: &Theme, symbols: &Symbols) -> (String, Style) {
        let spin = if self.spin.is_empty() {
            symbols.spinner.first().copied().unwrap_or(symbols.tool_running)
        } else {
            self.spin
        };
        match &self.state {
            State::Starting | State::Answering => (spin.to_string(), Style::default().fg(theme.core.accent)),
            State::Done => (symbols.tool_done.to_string(), Style::default().fg(theme.core.success)),
            State::Failed(_) => (symbols.tool_error.to_string(), Style::default().fg(theme.core.error)),
        }
    }

    /// Route one keystroke. Every key is consumed: the conversation behind the
    /// panel is not being edited while it is open.
    pub fn on_key(&mut self, key: KeyEvent) -> Outcome {
        match key.code {
            KeyCode::Esc => Outcome::Closed,
            KeyCode::Enter => match self.session_id.clone() {
                Some(session_id) => Outcome::Open(session_id),
                None => Outcome::Handled,
            },
            KeyCode::Up => {
                self.hold(self.top().saturating_sub(1));
                Outcome::Handled
            }
            KeyCode::Down => {
                let next = self.top().saturating_add(1);
                if next + self.height >= self.rows {
                    self.held = None;
                } else {
                    self.held = Some(next);
                }
                Outcome::Handled
            }
            KeyCode::PageUp => {
                self.hold(self.top().saturating_sub(self.height.max(1)));
                Outcome::Handled
            }
            KeyCode::PageDown => {
                let next = self.top().saturating_add(self.height.max(1));
                if next + self.height >= self.rows {
                    self.held = None;
                } else {
                    self.held = Some(next);
                }
                Outcome::Handled
            }
            _ => Outcome::Handled,
        }
    }

    /// The top row currently drawn.
    fn top(&self) -> usize {
        match self.held {
            Some(top) => top.min(self.limit()),
            None => self.limit(),
        }
    }

    /// The largest top row that still fills the body.
    fn limit(&self) -> usize {
        self.rows.saturating_sub(self.height)
    }

    /// Hold the view at `top`, following the end again when that is the end.
    fn hold(&mut self, top: usize) {
        if top >= self.limit() {
            self.held = None;
        } else {
            self.held = Some(top);
        }
    }
}

/// Draw the side question over `area`.
///
/// The answer's wrapped row count is recorded on the overlay so the scroll keys
/// move by rows rather than by lines, which is the unit the pane draws in.
pub fn draw(frame: &mut Frame<'_>, area: Rect, overlay: &mut SideOverlay, theme: &Theme, symbols: Symbols) {
    let lang = overlay.lang;
    // The panel is modal, so the conversation behind it is not being read; a
    // stray transcript character beside the border would look like part of it.
    frame.render_widget(Clear, area);
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        let hidden = crate::wrap::wrap_line(
            &Line::from(Span::styled(
                format!(" {}", i18n::screen(lang, ScreenKey::SideHidden)),
                Style::default().fg(theme.core.muted),
            )),
            usize::from(area.width).max(1),
        );
        frame.render_widget(Paragraph::new(hidden), area);
        return;
    }
    let width = area.width.saturating_sub(2).min(96);
    let panel = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y,
        width,
        height: area.height,
    };
    // The keys live in the bottom border, after where the question was asked
    // from, when it was asked from a message.
    let mut parts: Vec<String> = Vec::with_capacity(4);
    if let Some(boundary) = overlay.boundary.as_deref() {
        parts.push(i18n::screen(lang, ScreenKey::SideFrom).replace("{boundary}", boundary));
    }
    if let Some(session_id) = overlay.session_id.as_deref() {
        parts.push(i18n::screen(lang, ScreenKey::SideKeyOpen).replace("{id}", session_id));
    }
    parts.push(i18n::screen(lang, ScreenKey::SideKeyBack).to_string());
    if overlay.is_done() && overlay.held.is_some() {
        parts.push(i18n::screen(lang, ScreenKey::SideKeyScroll).to_string());
    }
    let hints = parts.join(&format!(" {} ", symbols.separator));
    let inner = frame::draw(
        frame,
        panel,
        i18n::screen(lang, ScreenKey::SideTitle),
        &hints,
        theme,
        &symbols,
    );
    // The text keeps one column from each edge, like a card's.
    let content = Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(2),
        ..inner
    };
    if content.width == 0 || content.height < 3 {
        return;
    }

    let question_len = ensure_question_lines(overlay, content.width, theme).len();
    let max_q_rows = usize::from(content.height.saturating_sub(2)).clamp(1, 4);
    let q_rows = u16::try_from(question_len.clamp(1, max_q_rows)).unwrap_or(1);
    let max_notice_rows = usize::from(content.height.saturating_sub(q_rows.saturating_add(2))).min(NOTICE_ROWS);
    let warning = Style::default().fg(theme.core.warning);
    let warning_prefix = format!("{} ", symbols.warning);
    let warning_indent = unicode_width::UnicodeWidthStr::width(warning_prefix.as_str());
    let wrap_width = usize::from(content.width.max(1));
    let mut wrapped_notices: Vec<Line<'static>> = overlay
        .notices
        .iter()
        .flat_map(|line| {
            let clean = look::sanitize_inline(line).into_owned();
            wrap_indented(
                &Line::from(vec![
                    Span::styled(warning_prefix.clone(), warning),
                    Span::styled(clean, warning),
                ]),
                wrap_width,
                warning_indent,
            )
        })
        .collect();
    let notices_in_footer = !wrapped_notices.is_empty() && wrapped_notices.len() <= max_notice_rows;
    let footer_notice_rows = if notices_in_footer { wrapped_notices.len() } else { 0 };
    let overflow_notices = !wrapped_notices.is_empty() && !notices_in_footer;
    let layout = Layout::vertical([
        Constraint::Length(q_rows),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(u16::try_from(footer_notice_rows).unwrap_or(0)),
    ]);
    let [question_area, status_area, body_area, notice_area] = layout.areas(content);

    let question = ensure_question_lines(overlay, content.width, theme).to_vec();
    frame.render_widget(Paragraph::new(question), question_area);

    let (mark, mark_style) = overlay.status_mark(theme, &symbols);
    let text_style = match &overlay.state {
        State::Failed(_) => Style::default().fg(theme.core.error),
        _ => Style::default().fg(theme.core.muted).add_modifier(Modifier::ITALIC),
    };
    let raw_status = overlay.status_line().into_owned();
    let clean_status = look::sanitize_inline(&raw_status).into_owned();
    let mark_width = crate::wrap::drawn_width(mark.as_str()) + 1;
    let status_budget = usize::from(status_area.width).saturating_sub(mark_width);
    let status_truncated =
        matches!(&overlay.state, State::Failed(_)) && crate::wrap::drawn_width(clean_status.as_str()) > status_budget;
    let status = look::truncate_text(&clean_status, status_budget, symbols.ellipsis).into_owned();
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(mark, mark_style),
            Span::raw(" "),
            Span::styled(status, text_style),
        ])),
        status_area,
    );

    if status_truncated || overflow_notices {
        let body_width = usize::from(body_area.width.max(1));
        let mut combined: Vec<Line<'static>> = if overlay.answer.is_empty() && status_truncated {
            Vec::new()
        } else {
            ensure_answer_rows(overlay, body_area.width.max(1), theme);
            overlay.answer_cache.rows.clone()
        };
        if status_truncated {
            let error_style = Style::default().fg(theme.core.error);
            let wrapped_error = wrap_indented(&Line::from(Span::styled(clean_status, error_style)), body_width, 0);
            if !combined.is_empty() {
                combined.push(Line::default());
            }
            combined.extend(wrapped_error);
        }
        if overflow_notices {
            if !combined.is_empty() {
                combined.push(Line::default());
            }
            combined.extend(std::mem::take(&mut wrapped_notices));
        }
        let total_rows = combined.len();
        overlay.rows = total_rows;
        overlay.height = usize::from(body_area.height);
        let top = overlay.top();
        let slice_top = top.min(usize::from(u16::MAX));
        let visible_end = slice_top.saturating_add(overlay.height).min(total_rows);
        let visible = if slice_top < visible_end {
            combined[slice_top..visible_end].to_vec()
        } else {
            Vec::new()
        };
        frame.render_widget(Paragraph::new(visible), body_area);
    } else {
        ensure_answer_rows(overlay, body_area.width.max(1), theme);
        let total_rows = overlay.answer_cache.rows.len();
        overlay.rows = total_rows;
        overlay.height = usize::from(body_area.height);
        let top = overlay.top();
        let slice_top = top.min(usize::from(u16::MAX));
        let visible_end = slice_top.saturating_add(overlay.height).min(total_rows);
        let visible = if slice_top < visible_end {
            overlay.answer_cache.rows[slice_top..visible_end].to_vec()
        } else {
            Vec::new()
        };
        frame.render_widget(Paragraph::new(visible), body_area);
    }
    if notices_in_footer {
        frame.render_widget(Paragraph::new(wrapped_notices), notice_area);
    }
}

/// Rows the question occupies, capped so a pasted paragraph cannot take the
/// whole panel away from the answer.
fn ensure_question_lines<'a>(overlay: &'a mut SideOverlay, width: u16, theme: &Theme) -> &'a [Line<'static>] {
    let accent = theme.core.accent;
    let text = theme.core.text;
    let stale = overlay
        .question_cache
        .as_ref()
        .is_none_or(|c| c.width != width || c.accent != accent || c.text != text);
    if stale {
        let question_line = Line::from(vec![
            Span::styled("Q: ", Style::default().fg(accent)),
            Span::styled(overlay.question.clone(), Style::default().fg(text)),
        ]);
        let lines = wrap_indented(&question_line, usize::from(width), QUESTION_INDENT);
        overlay.question_cache = Some(QuestionWrapCache {
            width,
            accent,
            text,
            lines,
        });
    }
    overlay.question_cache.as_ref().map_or(&[], |c| c.lines.as_slice())
}

/// The answer as wrapped rows, with a line saying what there is to read.
fn ensure_answer_rows(overlay: &mut SideOverlay, width: u16, theme: &Theme) {
    let lang = overlay.lang;
    let placeholder_kind = match &overlay.state {
        State::Failed(_) => 0u16,
        State::Done => 1,
        _ => 2,
    } << 8
        | lang as u16;
    let text_color = theme.core.text;
    let muted_color = theme.core.muted;
    let c = &mut overlay.answer_cache;
    if c.rendered_rev == overlay.answer_rev
        && c.width == width
        && c.text_color == text_color
        && c.muted_color == muted_color
        && c.placeholder_kind == placeholder_kind
    {
        return;
    }
    let can_incremental = c.width == width
        && c.text_color == text_color
        && c.muted_color == muted_color
        && !c.has_placeholder
        && c.committed_bytes <= overlay.answer.len()
        && (c.committed_bytes == 0 || overlay.answer.as_bytes().get(c.committed_bytes - 1) == Some(&b'\n'));
    if can_incremental {
        c.rows.truncate(c.committed_rows);
    } else {
        c.rows.clear();
        c.committed_bytes = 0;
        c.committed_rows = 0;
    }
    c.has_placeholder = false;
    let tail = &overlay.answer[c.committed_bytes..];
    if !tail.is_empty() {
        let style = Style::default().fg(text_color);
        let wrap_width = usize::from(width);
        let push_wrapped = |rows: &mut Vec<Line<'static>>, slice: &str| {
            for line in slice.lines() {
                let styled = Line::from(Span::styled(line.to_string(), style));
                let wrapped = wrap_indented(&styled, wrap_width, 0);
                if wrapped.is_empty() {
                    rows.push(Line::default());
                } else {
                    rows.extend(wrapped);
                }
            }
        };
        if let Some(last_nl) = tail.rfind('\n') {
            let settled_rel = last_nl + 1;
            push_wrapped(&mut c.rows, &tail[..settled_rel]);
            c.committed_bytes += settled_rel;
            c.committed_rows = c.rows.len();
            let rem = &tail[settled_rel..];
            if !rem.is_empty() {
                push_wrapped(&mut c.rows, rem);
            }
        } else {
            push_wrapped(&mut c.rows, tail);
        }
    }
    if c.rows.is_empty() {
        let placeholder = match &overlay.state {
            State::Failed(_) => "",
            State::Done => i18n::screen(lang, ScreenKey::SideNoAnswer),
            _ => i18n::screen(lang, ScreenKey::SideWaiting),
        };
        if !placeholder.is_empty() {
            let styled = Line::from(Span::styled(
                placeholder,
                Style::default().fg(muted_color).add_modifier(Modifier::ITALIC),
            ));
            c.rows.extend(wrap_indented(&styled, usize::from(width), 0));
            c.has_placeholder = true;
        }
    }
    c.width = width;
    c.text_color = text_color;
    c.muted_color = muted_color;
    c.placeholder_kind = placeholder_kind;
    c.rendered_rev = overlay.answer_rev;
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;

    use super::*;
    use crate::theme::SymbolPreset;

    fn render(overlay: &mut SideOverlay, width: u16, height: u16, preset: SymbolPreset) -> Buffer {
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| draw(frame, frame.area(), overlay, &theme, preset.symbols()))
            .expect("draw");
        terminal.backend().buffer().clone()
    }

    fn rows(buffer: &Buffer) -> Vec<String> {
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect()
            })
            .collect()
    }

    fn overlay() -> SideOverlay {
        SideOverlay::starting(1, "why is it slow?".to_string(), None)
    }

    #[test]
    fn starting_and_answering_turn_and_done_and_failed_end_with_their_own_mark() {
        let mut side = overlay();
        side.set_spin("⠙");
        let rows = rows_of(&mut side, SymbolPreset::Unicode);
        assert!(
            rows.iter()
                .any(|row| row.contains("⠙ starting a read-only side session")),
            "{rows:?}"
        );
        assert!(
            rows.iter().any(|row| row.contains("(waiting for the answer)")),
            "{rows:?}"
        );

        side.started("child-1".to_string());
        let rows = rows_of(&mut side, SymbolPreset::Unicode);
        assert!(
            rows.iter().any(|row| row.contains("⠙ the side session is answering")),
            "{rows:?}"
        );

        side.done("because of the cache".to_string());
        let rows = rows_of(&mut side, SymbolPreset::Unicode);
        assert!(
            rows.iter()
                .any(|row| row.contains("✓ done; the answer is stored in this side session")),
            "{rows:?}"
        );
        assert!(rows.iter().any(|row| row.contains("because of the cache")), "{rows:?}");
    }

    #[test]
    fn a_failed_question_shows_its_message_with_the_failure_mark_in_the_error_colour() {
        let theme = Theme::default();
        let mut side = overlay();
        side.failed("the fork was refused".to_string());
        let buffer = render(&mut side, 80, 14, SymbolPreset::Unicode);
        let rows = rows(&buffer);
        let (y, row) = rows
            .iter()
            .enumerate()
            .find(|(_, row)| row.contains("✕ the fork was refused"))
            .expect("the failure row");
        let x = row.chars().position(|c| c == '✕').expect("mark") as u16;
        assert_eq!(buffer[(x, y as u16)].fg, theme.core.error);
        assert_eq!(buffer[(x + 2, y as u16)].fg, theme.core.error);
        let ascii = rows_of(&mut side, SymbolPreset::Ascii);
        assert!(
            ascii.iter().any(|row| row.contains("x the fork was refused")),
            "{ascii:?}"
        );
    }

    fn rows_of(side: &mut SideOverlay, preset: SymbolPreset) -> Vec<String> {
        rows(&render(side, 80, 14, preset))
    }

    #[test]
    fn the_title_and_the_keys_are_in_the_border_and_follow_the_language() {
        let mut side = SideOverlay::starting(1, "q".to_string(), Some("msg-4".to_string()));
        side.started("child-1".to_string());
        let rows = rows_of(&mut side, SymbolPreset::Unicode);
        assert!(rows[0].contains("╭─ Side question "), "{:?}", rows[0]);
        assert!(
            rows[13].contains("from msg-4 · enter opens child-1 · esc returns to the conversation"),
            "{:?}",
            rows[13]
        );
        side.set_language(horon_agent_tool_types::Language::Ko);
        let rows = rows_of(&mut side, SymbolPreset::Unicode);
        assert!(rows[0].replace(' ', "").contains("곁가지질문"), "{:?}", rows[0]);
    }

    #[test]
    fn a_window_too_small_for_the_panel_says_where_the_question_went() {
        let mut side = overlay();
        let buffer = render(&mut side, 40, 6, SymbolPreset::Unicode);
        let rows = self::rows(&buffer);
        assert!(rows[0].contains("side question hidden"), "{rows:?}");
    }

    #[test]
    fn status_and_notices_strip_ansi_and_narrow_waiting_placeholder_wraps() {
        let mut side = SideOverlay::starting(1, "질문".to_string(), None);
        side.set_language(horon_agent_tool_types::Language::Ko);
        side.notice("\x1b[33m경고메시지\x1b[0m\n둘째줄".to_string());
        let narrow = rows(&render(&mut side, 22, 12, SymbolPreset::Unicode)).join("\n");
        let narrow_compact = narrow.replace(['\n', ' ', '│'], "");
        assert!(!narrow.contains("[33m") && !narrow.contains("[0m"), "{narrow}");
        assert!(
            narrow_compact.contains("경고메시지둘째줄"),
            "narrow wrapped notice must keep full text without truncation:\n{narrow}"
        );
        // "(답을 기다리는 중)" wraps cleanly across two rows rather than clipping at narrow width
        assert!(
            narrow.replace(' ', "").contains("(답을기다리는") && narrow.replace(' ', "").contains("중)"),
            "{narrow}"
        );

        // Long TurnStopped mid-stream notice on a narrow 34x12 pane wraps in full without `…`.
        let mut notice_side = SideOverlay::starting(3, "주의 테스트".to_string(), None);
        notice_side.set_language(horon_agent_tool_types::Language::Ko);
        notice_side.started("s_notice".to_string());
        notice_side.append("부분 답변 본문입니다.");
        notice_side.notice(
            "응답이 중단되었습니다: 공급자 속도 제한을 초과하여 곁가지 답변 생성을 끝까지 완료하지 못했습니다"
                .to_string(),
        );
        let notice_rows = rows(&render(&mut notice_side, 34, 12, SymbolPreset::Unicode));
        let notice_body = notice_rows[1..notice_rows.len() - 1].join("\n");
        let notice_compact = notice_body.replace(['\n', ' ', '│'], "");
        assert!(
            notice_compact.contains("끝까지완료하지못했습니다"),
            "long notice tail must wrap without truncation on 34x12:\n{notice_body}"
        );
        assert!(
            !notice_body.contains('…'),
            "long notice must not be truncated with ellipsis:\n{notice_body}"
        );

        side.failed("\x1b[31m실패원인\x1b[0m\n세부".to_string());
        let failed = rows(&render(&mut side, 60, 12, SymbolPreset::Unicode)).join("\n");
        assert!(!failed.contains("[31m") && !failed.contains("[0m"), "{failed}");
        assert!(failed.replace(' ', "").contains("실패원인세부"), "{failed}");

        // Long failure messages that truncate in the 1-line header must wrap in full inside the body.
        side.failed(
            "하네스 연결이 실패했습니다: 세션 저장소 경로 접근 권한이 부족하여 곁가지 세션을 만들 수 없습니다"
                .to_string(),
        );
        let narrow_fail = rows(&render(&mut side, 34, 12, SymbolPreset::Unicode)).join("\n");
        let narrow_fail_compact = narrow_fail.replace(['\n', ' ', '│'], "");
        assert!(
            narrow_fail_compact.contains("곁가지세션을만들수없습니다"),
            "long failure tail must remain readable in body:\n{narrow_fail}"
        );

        // Even after partial streamed answer text, a truncated long failure must remain readable in the body.
        let mut mid_fail = SideOverlay::starting(2, "부분 실패 질문".to_string(), None);
        mid_fail.set_language(horon_agent_tool_types::Language::Ko);
        mid_fail.started("s_mid".to_string());
        mid_fail.append("부분적으로 생성된 한국어 답변입니다.");
        mid_fail
            .failed("업스트림 스트림 연결이 중단되었습니다: 매우 긴 오류 메시지의 끝부분확인꼬리입니다".to_string());
        let mid_text = rows(&render(&mut mid_fail, 34, 12, SymbolPreset::Unicode)).join("\n");
        let mid_compact = mid_text.replace(['\n', ' ', '│'], "");
        assert!(
            mid_compact.contains("끝부분확인꼬리입니다"),
            "mid-stream failure tail must stay readable alongside partial answer:\n{mid_text}"
        );

        // A short footer notice must stay visible alongside a truncated long failure,
        // and standard command-failure prefixes localize in the open overlay.
        let mut both = SideOverlay::starting(4, "함께 표시".to_string(), None);
        both.set_language(horon_agent_tool_types::Language::Ko);
        both.notice("짧은 주의".to_string());
        both.failed(
            "could not start the side question: 세션 저장소 경로 접근 권한이 부족하여 곁가지 세션을 만들 수 없습니다"
                .to_string(),
        );
        let both_text = rows(&render(&mut both, 34, 12, SymbolPreset::Unicode)).join("\n");
        let both_compact = both_text.replace(['\n', ' ', '│'], "");
        assert!(
            both_compact.contains("짧은주의"),
            "short footer notice disappeared when failure status truncated:\n{both_text}"
        );
        assert!(
            both_compact.contains("곁가지질문을시작할수없습니다") && both_compact.contains("만들수없습니다"),
            "open overlay failure must localize prefix and wrap full tail:\n{both_text}"
        );

        // At minimum short height (34x8 -> content height 6, 4-row question leaves
        // max_notice_rows == 0 and body height 1), truncated failure + overflow notice
        // must stay scrollable without panicking or losing text.
        let mut tiny = SideOverlay::starting(
            5,
            "아주 긴 질문이 여러 줄을 차지해도 최소 높이에서 본문과 오버플로 주의문구가 스크롤되어야 합니다"
                .to_string(),
            None,
        );
        tiny.set_language(horon_agent_tool_types::Language::Ko);
        tiny.notice("짧은 높이 오버플로 주의문구입니다".to_string());
        tiny.failed("매우 긴 실패 메시지가 짧은 높이에서 본문으로 접혀 표시됩니다".to_string());
        let tiny_bottom = rows(&render(&mut tiny, 34, 8, SymbolPreset::Unicode)).join("\n");
        assert!(
            tiny_bottom.replace(['\n', ' ', '│'], "").contains("주의문구입니다"),
            "tiny short height must show overflow notice at bottom:\n{tiny_bottom}"
        );
        let _ = tiny.on_key(KeyEvent::new(KeyCode::PageUp, crossterm::event::KeyModifiers::NONE));
        let tiny_top = rows(&render(&mut tiny, 34, 8, SymbolPreset::Unicode)).join("\n");
        assert!(
            tiny_top != tiny_bottom,
            "tiny short height must scroll up from overflow notice:\n{tiny_top}"
        );
    }
}
