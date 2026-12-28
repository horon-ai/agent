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
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use super::frame;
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

#[derive(Default)]
struct WrappedCache {
    width: u16,
    muted: ratatui::style::Color,
    text: ratatui::style::Color,
    ascii: bool,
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
        let key = crate::keys::hangul::latin(key);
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
                            label: crate::i18n::screen(self.lang, crate::i18n::ScreenKey::CopyLabelSelection),
                            text,
                        }
                    }
                    None => Outcome::Handled,
                };
            }
            KeyCode::Char('c') => {
                return Outcome::Copy {
                    label: crate::i18n::screen(self.lang, crate::i18n::ScreenKey::CopyLabelSessionReport),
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
        let text = selection.text(&self.cache.rows[start..end], self.geometry.width, &[]);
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

    /// Rebuild cached wrapped lines only when the width, theme colors, or ASCII symbol mode change.
    fn ensure_wrapped(&mut self, width: u16, theme: &Theme, symbols: &crate::theme::Symbols) {
        let width = width.max(1);
        let ascii = symbols.separator.is_ascii();
        if !self.cache.rows.is_empty()
            && self.cache.width == width
            && self.cache.muted == theme.core.muted
            && self.cache.text == theme.core.text
            && self.cache.ascii == ascii
        {
            return;
        }
        if self.cache.width != width {
            self.selection = None;
        }
        let muted = Style::default().fg(theme.core.muted);
        let text = Style::default().fg(theme.core.text);
        let wrap_width = usize::from(width);
        let adapted = crate::look::adapt_chrome(&self.text, symbols);
        let mut rows = Vec::new();
        for line in adapted.lines() {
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
            ascii,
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
    frame.render_widget(Clear, area);
    let width = area.width.min(MAX_WIDTH);
    let panel = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y,
        width,
        height: area.height,
    };
    // The text keeps one column from each edge of the frame, like a card's.
    let body = Rect {
        x: panel.x + 2,
        y: panel.y + 1,
        width: panel.width.saturating_sub(4),
        height: panel.height.saturating_sub(2),
    };
    if body.width < 4 || body.height < 1 {
        overlay.geometry = Geometry::default();
        overlay.selection = None;
        frame::draw(frame, panel, &overlay.title, "", theme, &symbols);
        return;
    }

    overlay.ensure_wrapped(body.width, theme, &symbols);
    overlay.rows = overlay.cache.rows.len();
    overlay.height = usize::from(body.height);
    overlay.top = overlay.top.min(overlay.limit());
    let end = (overlay.top + overlay.height).min(overlay.rows);

    // The keys live in the bottom border. The position leads, so on a narrow
    // frame the key list is what gets cut, never the rows the reader is
    // looking at; a copy's outcome replaces both until the next key.
    let keys = crate::i18n::ui(overlay.lang, crate::i18n::UiKey::InfoFooterKeys);
    let hints = if let Some(note) = overlay.note.as_deref() {
        note.to_string()
    } else if overlay.rows > overlay.height {
        let joiner = if overlay.lang == horon_agent_tool_types::Language::En {
            "of"
        } else {
            "/"
        };
        format!(
            "{}-{end} {joiner} {} {} {}",
            overlay.top + 1,
            overlay.rows,
            symbols.separator,
            keys.trim()
        )
    } else {
        keys.trim().to_string()
    };
    frame::draw(frame, panel, &overlay.title, &hints, theme, &symbols);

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
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::theme::SymbolPreset;

    fn render(overlay: &mut InfoOverlay, width: u16, height: u16, preset: SymbolPreset) -> Vec<String> {
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|frame| draw(frame, frame.area(), overlay, &theme, preset.symbols()))
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| (0..width).map(|x| buffer[(x, y)].symbol().to_string()).collect())
            .collect()
    }

    #[test]
    fn the_report_is_framed_with_its_title_in_the_top_border_and_keys_in_the_bottom() {
        let mut overlay = InfoOverlay::new("Session", "Model\nname: sonnet");
        let rows = render(&mut overlay, 60, 8, SymbolPreset::Unicode);
        assert!(rows[0].starts_with("╭─ Session "), "{:?}", rows[0]);
        assert!(rows[7].starts_with("╰─ ↑↓/PgUp/PgDn scroll"), "{:?}", rows[7]);
        assert!(rows[2].contains("name: sonnet"), "{rows:?}");
    }

    #[test]
    fn the_frame_never_grows_past_its_widest_size_and_stays_centred() {
        let mut overlay = InfoOverlay::new("Session", "Model");
        let rows = render(&mut overlay, 130, 6, SymbolPreset::Unicode);
        let top = &rows[0];
        let start = top.chars().position(|c| c == '╭').expect("corner");
        let end = top.chars().position(|c| c == '╮').expect("corner");
        assert_eq!(end - start + 1, usize::from(MAX_WIDTH));
        assert_eq!(start, 10);
    }

    #[test]
    fn a_report_taller_than_the_frame_shows_where_the_view_is_in_the_bottom_border() {
        let text: String = (0..30).map(|n| format!("row {n}: x\n")).collect();
        let mut overlay = InfoOverlay::new("Session", text);
        let rows = render(&mut overlay, 80, 10, SymbolPreset::Ascii);
        assert!(rows[9].starts_with("+- 1-8 of 30 | "), "{:?}", rows[9]);
    }

    #[test]
    fn resizing_info_overlay_clears_stale_selection_and_tiny_pane_resets_geometry() {
        let mut overlay = InfoOverlay::new("Session", "summary: 한글 긴 보고서 내용입니다 alpha beta gamma delta");
        let _ = render(&mut overlay, 80, 10, SymbolPreset::Unicode);
        overlay.press(2, 1);
        overlay.drag(20, 1);
        overlay.release();
        assert!(overlay.selected_text().is_some());

        // Changing width invalidates wrapped coordinates and must clear stale selection.
        let _ = render(&mut overlay, 30, 10, SymbolPreset::Unicode);
        assert!(overlay.selected_text().is_none());

        // Shrinking below minimum body size must clear geometry so clicks do not hit stale coordinates.
        let _ = render(&mut overlay, 6, 4, SymbolPreset::Unicode);
        assert_eq!(overlay.geometry.width, 0);
        assert_eq!(overlay.geometry.rows, 0);
    }
}
