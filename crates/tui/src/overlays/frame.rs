//! The rounded frame every overlay is drawn in.
//!
//! A picker, the settings screen, a report and a side question share one
//! chrome: the box of the glyph preset in `core.border`, the title written into
//! the top border in the accent colour, and the keys that work on this screen
//! written into the bottom border. Each used to draw its own block, with its
//! own title mark and a footer row of its own, so the same overlay looked
//! different from one command to the next.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::look;
use crate::theme::{Symbols, Theme};

/// Columns a border row spends besides its text: two corners, the dash that
/// opens the row and the space on each side of the text.
const CHROME: usize = 5;

/// Draw the frame around `rect` and answer the cells inside it.
///
/// `title` is written into the top border and `hints` into the bottom border;
/// each is cut with the preset's ellipsis when the frame is too narrow for it,
/// and `hints` may be empty. A rectangle too small for a border answers an
/// empty one and draws nothing.
pub(crate) fn draw(
    frame: &mut Frame<'_>,
    rect: Rect,
    title: &str,
    hints: &str,
    theme: &Theme,
    symbols: &Symbols,
) -> Rect {
    draw_with_hint_style(
        frame,
        rect,
        title,
        hints,
        Style::default().fg(theme.core.muted),
        theme,
        symbols,
    )
}

/// Same as [`draw`], using `hint_style` for the bottom-border text (for
/// example to surface a validation error in the error colour when compact
/// layout has only one footer row).
pub(crate) fn draw_with_hint_style(
    frame: &mut Frame<'_>,
    rect: Rect,
    title: &str,
    hints: &str,
    hint_style: Style,
    theme: &Theme,
    symbols: &Symbols,
) -> Rect {
    if rect.width < 2 || rect.height < 2 {
        return Rect::default();
    }
    let border = symbols.border;
    let edge = Style::default().fg(theme.core.border);
    let width = usize::from(rect.width);
    let title_style = Style::default().fg(theme.core.accent).add_modifier(Modifier::BOLD);

    let top = bar(
        border.top_left,
        border.top_right,
        title,
        title_style,
        width,
        symbols,
        edge,
    );
    let hints = crate::look::key_names(hints.trim(), symbols);
    let bottom = bar(
        border.bottom_left,
        border.bottom_right,
        &hints,
        hint_style,
        width,
        symbols,
        edge,
    );
    frame.render_widget(Paragraph::new(top), Rect::new(rect.x, rect.y, rect.width, 1));
    frame.render_widget(
        Paragraph::new(bottom),
        Rect::new(rect.x, rect.bottom() - 1, rect.width, 1),
    );
    let buffer = frame.buffer_mut();
    for y in rect.y + 1..rect.bottom() - 1 {
        buffer.set_string(rect.x, y, border.vertical, edge);
        buffer.set_string(rect.right() - 1, y, border.vertical, edge);
    }
    Rect::new(rect.x + 1, rect.y + 1, rect.width - 2, rect.height.saturating_sub(2))
}

/// One border row: the corners, a dash, the text between spaces, then dashes
/// to the far corner.
fn bar(
    left: &'static str,
    right: &'static str,
    text: &str,
    style: Style,
    width: usize,
    symbols: &Symbols,
    edge: Style,
) -> Line<'static> {
    let dash = symbols.border.horizontal;
    let room = width.saturating_sub(CHROME);
    let mut spans = vec![Span::styled(left, edge)];
    if text.is_empty() || room == 0 {
        spans.push(Span::styled(dash.repeat(width.saturating_sub(2)), edge));
    } else {
        let text = look::truncate_text(text, room, symbols.ellipsis).into_owned();
        let used = CHROME + look::spans_width(&[Span::raw(text.as_str())]);
        spans.push(Span::styled(dash, edge));
        spans.push(Span::styled(format!(" {text} "), style));
        spans.push(Span::styled(dash.repeat(width.saturating_sub(used)), edge));
    }
    spans.push(Span::styled(right, edge));
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::theme::SymbolPreset;

    fn rows(preset: SymbolPreset, width: u16, title: &str, hints: &str) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, 4)).expect("terminal");
        let theme = Theme::default();
        let symbols = preset.symbols();
        terminal
            .draw(|frame| {
                let inner = draw(frame, frame.area(), title, hints, &theme, &symbols);
                assert_eq!(inner, Rect::new(1, 1, width - 2, 2));
            })
            .expect("draw");
        let buffer = terminal.backend().buffer().clone();
        (0..4)
            .map(|y| (0..width).map(|x| buffer[(x, y)].symbol().to_string()).collect())
            .collect()
    }

    #[test]
    fn the_title_and_the_keys_sit_in_the_borders_of_a_rounded_box() {
        let rows = rows(SymbolPreset::Unicode, 24, "Models", "enter select · esc");
        assert_eq!(rows[0], "╭─ Models ─────────────╮");
        assert_eq!(rows[1], "│                      │");
        assert_eq!(rows[3], "╰─ enter select · esc ─╯");
    }

    #[test]
    fn the_ascii_preset_draws_a_plain_box_and_a_long_title_ends_in_three_dots() {
        let rows = rows(SymbolPreset::Ascii, 16, "A very long title", "");
        assert_eq!(rows[0], "+- A very l... +");
        assert_eq!(rows[1], "|              |");
        assert_eq!(rows[3], "+--------------+");
    }
}
