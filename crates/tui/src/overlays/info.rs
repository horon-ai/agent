//! A read-only report drawn as a panel over the conversation: `/session`.
//!
//! The report arrives as text: a line with no `key: value` shape is a section
//! heading, a blank line separates sections, and every other line is a field
//! whose key is drawn muted. The panel scrolls with the arrow and page keys and
//! the wheel, and `esc`, `q` or `enter` closes it, revealing the conversation
//! exactly as it was.
//!
//! The client holds the terminal's mouse capture for the wheel, which also
//! takes the terminal's own drag selection, so the panel selects itself the way
//! the conversation does: a left-button drag over the report marks a range,
//! `ctrl+c` (or `cmd+c`) copies it, and `c` copies the whole report. A copy's
//! outcome is drawn in the footer, because the conversation line that reports
//! it is hidden under the panel.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};

use crate::selection::{Edge, Geometry, Selection};
use crate::theme::Theme;
use crate::wrap::wrap_indented;

/// Widest the panel grows; a wider pane keeps it centred.
const MAX_WIDTH: u16 = 110;

/// What a key on the panel asks the client to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The key was consumed here.
    Handled,
    /// Close the panel.
    Closed,
    /// Copy `text`, named `label` in the copy's report.
    Copy { label: &'static str, text: String },
}

/// Static horizontal rule (`MAX_WIDTH == 110` cells max).
const INFO_RULE_BAR: &str =
    "──────────────────────────────────────────────────────────────────────────────────────────────────────────────";

#[derive(Default)]
struct WrappedCache {
    width: u16,
    muted: ratatui::style::Color,
    text: ratatui::style::Color,
    rows: Vec<Line<'static>>,
}

/// One report on screen.
pub struct InfoOverlay {
    title: String,
    text: String,
    /// The first wrapped row drawn.
    top: usize,
    /// Rows the report wrapped to, and the rows the body showed, last frame.
    rows: usize,
    height: usize,
    cache: WrappedCache,
    lang: horon_agent_tool_types::Language,
    /// Where the body's rows sat on the last frame, for the mouse.
    geometry: Geometry,
    /// The range a drag marked, if any.
    selection: Option<Selection>,
    /// The last copy's outcome, drawn in the footer until the next key.
    note: Option<String>,
}

impl InfoOverlay {
    pub fn new(title: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            text: text.into(),
            top: 0,
            rows: 0,
            height: 0,
            cache: WrappedCache::default(),
            lang: horon_agent_tool_types::Language::En,
            geometry: Geometry::default(),
            selection: None,
            note: None,
        }
    }

    pub fn with_language(mut self, lang: horon_agent_tool_types::Language) -> Self {
        self.lang = lang;
        self
    }

    pub fn set_language(&mut self, lang: horon_agent_tool_types::Language) {
        self.lang = lang;
    }

    /// The report as it arrived.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Route one keystroke. Every key is consumed while the panel is open.
    pub fn on_key(&mut self, key: KeyEvent) -> Outcome {
        let page = self.height.max(1);
        self.note = None;
        let chord = key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER);
        match key.code {
            // A copy chord copies the range and clears it; with nothing
            // selected there is nothing for it to mean, so it is only consumed.
            KeyCode::Char('c') if chord => {
                return match self.selected_text() {
                    Some(text) => {
                        self.selection = None;
                        Outcome::Copy {
                            label: "the selection",
                            text,
                        }
                    }
                    None => Outcome::Handled,
                };
            }
            KeyCode::Char('c') => {
                return Outcome::Copy {
                    label: "the session report",
                    text: self.text.clone(),
                };
            }
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => return Outcome::Closed,
            KeyCode::Up | KeyCode::Char('k') => self.scroll_up(1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_down(1),
            KeyCode::PageUp => self.scroll_up(page),
            KeyCode::PageDown | KeyCode::Char(' ') => self.scroll_down(page),
            KeyCode::Home => self.top = 0,
            KeyCode::End => self.top = self.limit(),
            _ => {}
        }
        Outcome::Handled
    }

    /// A left-button press: start a range on the report row under the
    /// pointer, or drop the range when the press is outside the report.
    pub fn press(&mut self, column: u16, row: u16) {
        let geometry = self.geometry;
        let inside = geometry.rows > 0
            && row >= geometry.top
            && usize::from(row - geometry.top) < geometry.rows
            && column >= geometry.left
            && column - geometry.left < geometry.width;
        self.selection = inside.then(|| Selection::start(geometry.locate(column, row).0));
    }

    /// A drag with the button held: extend the range to the pointer.
    pub fn drag(&mut self, column: u16, row: u16) {
        let (point, edge) = self.geometry.locate(column, row);
        if let Some(selection) = self.selection.as_mut() {
            selection.extend(point, edge);
        }
    }

    /// The button went up: keep a range that covers more than one cell.
    pub fn release(&mut self) {
        if let Some(selection) = self.selection.as_mut()
            && !selection.finish()
        {
            self.selection = None;
        }
    }

    /// Scroll one row toward the edge a held drag is past. Answers whether the
    /// report moved, so the loop draws a frame for it.
    pub fn drag_scroll(&mut self) -> bool {
        let before = self.top;
        match self.selection.as_ref().and_then(Selection::scrolling) {
            Some(Edge::Above) => self.scroll_up(1),
            Some(Edge::Below) => self.scroll_down(1),
            None => return false,
        }
        self.top != before
    }

    /// The text the range covers, including rows scrolled out of the body.
    pub fn selected_text(&self) -> Option<String> {
        let selection = self.selection.as_ref().filter(|selection| !selection.is_empty())?;
        let (newest, count) = selection.covered();
        let total = self.cache.rows.len();
        let end = total.checked_sub(newest)?;
        let start = end.saturating_sub(count);
        let text = selection.text(&self.cache.rows[start..end], self.geometry.width);
        (!text.trim().is_empty()).then_some(text)
    }

    /// Show a copy's outcome in the footer until the next key.
    pub fn set_note(&mut self, note: impl Into<String>) {
        self.note = Some(note.into());
    }

    pub fn scroll_up(&mut self, rows: usize) {
        self.top = self.top.saturating_sub(rows);
    }

    pub fn scroll_down(&mut self, rows: usize) {
        self.top = self.top.saturating_add(rows).min(self.limit());
    }

    fn limit(&self) -> usize {
        self.rows.saturating_sub(self.height)
    }

    /// Rebuild cached wrapped lines only when the width or theme colors change.
    fn ensure_wrapped(&mut self, width: u16, theme: &Theme) {
        let width = width.max(1);
        if !self.cache.rows.is_empty()
            && self.cache.width == width
            && self.cache.muted == theme.core.muted
            && self.cache.text == theme.core.text
        {
            return;
        }
        let muted = Style::default().fg(theme.core.muted);
        let text = Style::default().fg(theme.core.text);
        let wrap_width = usize::from(width);
        let mut rows = Vec::new();
        for line in self.text.lines() {
            let styled = match line.split_once(": ") {
                Some((key, value)) if !key.is_empty() && !key.contains("  ") => Line::from(vec![
                    Span::styled(format!("{key}: "), muted),
                    Span::styled(value.to_string(), text),
                ]),
                _ if line.trim().is_empty() => Line::default(),
                _ => Line::from(Span::styled(line.to_string(), text.add_modifier(Modifier::BOLD))),
            };
            rows.extend(wrap_indented(&styled, wrap_width, 0));
        }
        self.cache = WrappedCache {
            width,
            muted: theme.core.muted,
            text: theme.core.text,
            rows,
        };
    }
}

/// Draw the report over `area`.
pub fn draw(
    frame: &mut Frame<'_>,
    area: Rect,
    overlay: &mut InfoOverlay,
    theme: &Theme,
    symbols: crate::theme::Symbols,
) {
    // The glyph preset the overlay's redesign draws its frame with.
    let _ = symbols;
    frame.render_widget(Clear, area);
    let width = area.width.min(MAX_WIDTH);
    let panel = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y,
        width,
        height: area.height,
    };
    let border = Style::default().fg(theme.core.accent);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border)
        .title(Span::styled(
            format!(" {} ", overlay.title),
            Style::default().fg(theme.core.warning).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(panel);
    frame.render_widget(block, panel);
    if inner.width < 4 || inner.height < 3 {
        return;
    }
    // The text keeps two columns from each edge, like a card's.
    let padded = Rect {
        x: inner.x + 2,
        width: inner.width - 4,
        ..inner
    };
    let [body, rule, footer] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(1), Constraint::Length(1)]).areas(padded);

    overlay.ensure_wrapped(body.width, theme);
    overlay.rows = overlay.cache.rows.len();
    overlay.height = usize::from(body.height);
    overlay.top = overlay.top.min(overlay.limit());
    let end = (overlay.top + overlay.height).min(overlay.rows);
    let visible = overlay.cache.rows[overlay.top..end].to_vec();
    overlay.geometry = Geometry {
        top: body.y,
        rows: visible.len(),
        width: body.width,
        offset: overlay.rows - end,
        left: body.x,
    };
    frame.render_widget(Paragraph::new(visible), body);
    if let Some(selection) = overlay.selection.as_mut() {
        selection.paint(frame.buffer_mut(), &overlay.geometry);
    }

    let rule_area = Rect {
        x: inner.x,
        width: inner.width,
        ..rule
    };
    let rule_bytes = usize::from(inner.width).min(usize::from(MAX_WIDTH)) * '─'.len_utf8();
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(&INFO_RULE_BAR[..rule_bytes], border))),
        rule_area,
    );
    let base_footer = crate::i18n::ui(overlay.lang, crate::i18n::UiKey::InfoFooterKeys);
    let footer_span = if let Some(note) = overlay.note.as_deref() {
        Span::styled(format!(" {note}"), Style::default().fg(theme.core.accent))
    } else if overlay.rows > overlay.height {
        // The position leads: on a narrow panel the key list is what gets
        // cut, never the rows the reader is looking at.
        let range = if overlay.lang == horon_agent_tool_types::Language::En {
            format!(" {}-{} of {} ·{base_footer}", overlay.top + 1, end, overlay.rows)
        } else {
            format!(" {}-{} / {} ·{base_footer}", overlay.top + 1, end, overlay.rows)
        };
        Span::styled(range, Style::default().fg(theme.core.muted))
    } else {
        Span::styled(base_footer, Style::default().fg(theme.core.muted))
    };
    frame.render_widget(Paragraph::new(Line::from(footer_span)), footer);
}
