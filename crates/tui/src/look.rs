//! The small pieces every element of the screen is drawn with.
//!
//! The redesigned screen has one grammar: a card is a left rail in the colour
//! of its state, an optional tinted face behind it, and text indented after the
//! rail; a decision is a row of key chips; a header is a label on the left and
//! a quieter status on the right. Each element used to spell these out on its
//! own, with its own glyphs and widths. They live here so a tool call, a prompt,
//! a panel and an overlay draw the same rail the same way, and so a change of
//! glyph preset or colour depth reaches all of them at once.
//!
//! Everything here is a pure function of its arguments and returns owned
//! `'static` spans, the form the transcript pane keeps between frames.

use std::borrow::Cow;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::theme::{Symbols, Theme};
use crate::wrap;

/// The phase a piece of work is in, which picks its glyph, its word's colour
/// and its rail.
///
/// Every element that shows work in progress (a tool call, a subagent, a to-do,
/// a side question) maps its own states onto these, so one phase looks the same
/// wherever it appears.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Arguments still arriving; nothing runs yet.
    Preparing,
    /// Running now.
    Running,
    /// Finished without an error.
    Done,
    /// Finished with an error.
    Failed,
    /// Waiting for someone to answer.
    Waiting,
    /// Allowed by an answer; it never ran in this card.
    Allowed,
    /// Refused or left unanswered.
    Denied,
    /// Stopped because the reader interrupted the turn.
    Cancelled,
    /// Ended with its turn for another reason.
    Ended,
    /// Queued behind other work.
    Queued,
}

impl Phase {
    /// The glyph this phase is marked with. A running phase turns: `spin` is
    /// the frame this draw shows.
    pub(crate) fn glyph(self, symbols: &Symbols, spin: &'static str) -> &'static str {
        match self {
            Self::Preparing => symbols.tool_preparing,
            Self::Running => spin,
            Self::Done => symbols.tool_done,
            Self::Failed => symbols.tool_error,
            Self::Waiting => symbols.tool_waiting,
            Self::Allowed => symbols.bullet,
            Self::Denied => symbols.tool_denied,
            Self::Cancelled => symbols.tool_cancelled,
            Self::Ended => symbols.tool_ended,
            Self::Queued => symbols.todo_pending,
        }
    }

    /// The colour of this phase's glyph, rail and status word.
    pub(crate) fn color(self, theme: &Theme) -> ratatui::style::Color {
        match self {
            Self::Preparing | Self::Running => theme.transcript.tool_running,
            Self::Done => theme.transcript.tool_done,
            Self::Failed | Self::Denied => theme.transcript.tool_error,
            Self::Waiting => theme.core.warning,
            Self::Allowed | Self::Cancelled | Self::Ended | Self::Queued => theme.core.muted,
        }
    }

    /// The colour of the rail. A finished, quiet card keeps a decorative rail
    /// so the tinted ones stand out when the reader scans the edge.
    pub(crate) fn rail_color(self, theme: &Theme) -> ratatui::style::Color {
        match self {
            Self::Done | Self::Allowed | Self::Cancelled | Self::Ended | Self::Queued => theme.surface.dim,
            _ => self.color(theme),
        }
    }

    /// The face behind a card in this phase: a tint for the phases that ask
    /// for attention, none for the settled ones.
    pub(crate) fn face(self, theme: &Theme) -> Option<ratatui::style::Color> {
        if !theme.depth.has_backgrounds() {
            return None;
        }
        match self {
            Self::Preparing | Self::Running => Some(theme.surface.card_running),
            Self::Failed | Self::Denied => Some(theme.surface.card_error),
            Self::Waiting => Some(theme.surface.card_waiting),
            _ => None,
        }
        .filter(|color| *color != ratatui::style::Color::Reset)
    }
}

/// What one frame paints a panel with: the theme, the glyph preset, the
/// turning mark of this frame and the reader's language.
#[derive(Clone, Copy)]
pub(crate) struct Paint<'a> {
    pub(crate) theme: &'a Theme,
    pub(crate) symbols: Symbols,
    pub(crate) spin: &'static str,
    pub(crate) lang: horon_agent_tool_types::Language,
}

/// The rail sides a card's rows are drawn between: the heavy rail in `rail`,
/// one blank column after it, and the face filled to the pane's right edge.
pub(crate) fn rail_sides(symbols: &Symbols, rail: Style, face: Option<ratatui::style::Color>) -> wrap::Sides {
    let fill = face.map_or_else(Style::default, |color| Style::default().bg(color));
    wrap::Sides::rail(symbols.rail, rail.patch(fill), fill)
}

/// The thin rail sides of secondary text: a quote, a thought, a code block.
pub(crate) fn thin_rail_sides(symbols: &Symbols, rail: Style, face: Option<ratatui::style::Color>) -> wrap::Sides {
    let fill = face.map_or_else(Style::default, |color| Style::default().bg(color));
    wrap::Sides::rail(symbols.rail_thin, rail.patch(fill), fill)
}

/// A key chip: the key in the accent colour, bold, and what it does after it.
///
/// The key is named the way the bindings name it, so a remapped key shows its
/// new name; the label is the action in the reader's language.
pub(crate) fn key_chip(key: &str, label: &str, theme: &Theme) -> [Span<'static>; 3] {
    [
        Span::styled(
            key.to_string(),
            Style::default().fg(theme.core.accent).add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(label.to_string(), Style::default().fg(theme.core.text)),
    ]
}

/// Key chips side by side, two blank columns apart.
pub(crate) fn key_chips(chips: &[(&str, &str)], theme: &Theme) -> Vec<Span<'static>> {
    let mut spans = Vec::with_capacity(chips.len() * 4);
    for (index, (key, label)) in chips.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw("  "));
        }
        spans.extend(key_chip(key, label, theme));
    }
    spans
}

/// The columns `spans` take on screen.
pub(crate) fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|span| wrap::drawn_width(&span.content)).sum()
}

/// One row `width` columns wide: `left` from the first column and `right`
/// against the last, the gap between them in `fill`.
///
/// When both do not fit, `right` is dropped first, because the left side
/// carries what the row is (a name, a title) and the right what it adds (a
/// time, a count); then `left` is cut with the preset's ellipsis.
pub(crate) fn split_row(
    left: Vec<Span<'static>>,
    right: Vec<Span<'static>>,
    width: usize,
    fill: Style,
    ellipsis: &'static str,
) -> Line<'static> {
    let left_width = spans_width(&left);
    let right_width = spans_width(&right);
    let mut spans = if left_width + right_width < width {
        let gap = width - left_width - right_width;
        let mut spans = left;
        spans.push(Span::styled(wrap::padding(gap).content, fill));
        spans.extend(right);
        spans
    } else if left_width <= width {
        let mut spans = left;
        spans.push(Span::styled(wrap::padding(width - left_width).content, fill));
        spans
    } else {
        let mut spans = truncate_spans(left, width, ellipsis);
        // A wide character dropped at the edge leaves a column short; the
        // row is padded so a face behind it has no hole.
        let used = spans_width(&spans);
        if used < width {
            spans.push(Span::styled(wrap::padding(width - used).content, fill));
        }
        spans
    };
    spans.shrink_to_fit();
    Line::from(spans)
}

/// `spans` cut to `width` columns, ending in `ellipsis` when anything was cut.
///
/// A wide character that would straddle the edge is dropped whole, so the row
/// never draws half a glyph.
pub(crate) fn truncate_spans(spans: Vec<Span<'static>>, width: usize, ellipsis: &'static str) -> Vec<Span<'static>> {
    if spans_width(&spans) <= width {
        return spans;
    }
    let mark = ellipsis.width();
    let budget = width.saturating_sub(mark);
    let mut out = Vec::with_capacity(spans.len() + 1);
    let mut used = 0;
    let mut last_style = Style::default();
    for span in spans {
        last_style = span.style;
        let span_width = wrap::drawn_width(&span.content);
        if used + span_width <= budget {
            used += span_width;
            out.push(span);
            continue;
        }
        let mut kept = String::new();
        for character in span.content.chars() {
            let cell = unicode_width::UnicodeWidthChar::width(character).unwrap_or(0);
            if used + cell > budget {
                break;
            }
            used += cell;
            kept.push(character);
        }
        if !kept.is_empty() {
            out.push(Span::styled(kept, span.style));
        }
        break;
    }
    if width >= mark {
        out.push(Span::styled(ellipsis, last_style));
    }
    out
}

/// Strip ANSI escape sequences and flatten control characters into single
/// inline spaces so multi-line or escape-bearing text never drives the terminal.
pub(crate) fn sanitize_inline<'a>(text: &'a str) -> Cow<'a, str> {
    let has_control = if text.is_ascii() {
        text.bytes().any(|byte| byte < 0x20 || byte == 0x7f)
    } else {
        text.chars().any(char::is_control)
    };
    if !has_control {
        return Cow::Borrowed(text);
    }
    let stripped = strip_ansi_escapes(text);
    let mut flat = String::with_capacity(stripped.len());
    let mut prev_space = false;
    for ch in stripped.chars() {
        if matches!(ch, '\n' | '\r' | '\t') {
            if !prev_space && !flat.is_empty() {
                flat.push(' ');
                prev_space = true;
            }
        } else if ch.is_control() {
            continue;
        } else {
            flat.push(ch);
            prev_space = false;
        }
    }
    Cow::Owned(flat.trim_end().to_string())
}

/// `text` cut to `width` columns with `ellipsis`, borrowed when it fits.
///
/// Any ANSI escape sequences are stripped whole (rather than dropping only
/// `ESC` and leaving parameter bytes like `[31m` behind) and control
/// characters are collapsed so single-line callers never leak raw escapes or
/// embedded newlines into the terminal.
pub(crate) fn truncate_text<'a>(text: &'a str, width: usize, ellipsis: &'static str) -> Cow<'a, str> {
    let sanitized = sanitize_inline(text);
    if wrap::drawn_width(&sanitized) <= width {
        return sanitized;
    }
    let budget = width.saturating_sub(ellipsis.width());
    let mut used = 0;
    let mut out = String::with_capacity(sanitized.len().min(width * 4) + ellipsis.len());
    for character in sanitized.chars() {
        let cell = unicode_width::UnicodeWidthChar::width(character).unwrap_or(0);
        if used + cell > budget {
            break;
        }
        used += cell;
        out.push(character);
    }
    if width >= ellipsis.width() {
        out.push_str(ellipsis);
    }
    Cow::Owned(out)
}

/// `text` with the arrow keys it names spelled out when the preset draws no
/// arrows: `↑↓ move` reads `up/down move` in the ascii preset, as it is typed
/// on a keyboard, and is borrowed unchanged everywhere else.
pub(crate) fn key_names<'a>(text: &'a str, symbols: &Symbols) -> Cow<'a, str> {
    const NAMES: [(&str, &str); 6] = [
        ("↑↓", "up/down"),
        ("←→", "left/right"),
        ("↑", "up"),
        ("↓", "down"),
        ("←", "left"),
        ("→", "right"),
    ];
    if !symbols.arrow.is_ascii() || !text.contains(['↑', '↓', '←', '→']) {
        return Cow::Borrowed(text);
    }
    let mut out = text.to_string();
    for (arrows, name) in NAMES {
        out = out.replace(arrows, name);
    }
    Cow::Owned(out)
}

/// Adapt formatted UI chrome (` · `, `…`, ` ⏎ `) to the active symbol preset
/// when ASCII symbols are active, leaving Unicode mode unchanged.
pub(crate) fn adapt_chrome<'a>(text: &'a str, symbols: &Symbols) -> Cow<'a, str> {
    if !symbols.separator.is_ascii() || (!text.contains(" · ") && !text.contains('…') && !text.contains(" ⏎ ")) {
        return Cow::Borrowed(text);
    }
    let mut out = text.to_string();
    if out.contains(" · ") {
        out = out.replace(" · ", &format!(" {} ", symbols.separator));
    }
    if out.contains('…') {
        out = out.replace('…', symbols.ellipsis);
    }
    if out.contains(" ⏎ ") {
        out = out.replace(" ⏎ ", " / ");
    }
    Cow::Owned(out)
}

/// A thin progress bar `cells` wide, `done` of `total` filled.
pub(crate) fn progress_bar(
    done: usize,
    total: usize,
    cells: usize,
    symbols: &Symbols,
    full: Style,
    empty: Style,
) -> [Span<'static>; 2] {
    let filled = if total == 0 {
        0
    } else {
        (done.min(total) * cells).div_ceil(total).min(cells)
    };
    [
        Span::styled(symbols.progress_full.repeat(filled), full),
        Span::styled(symbols.progress_empty.repeat(cells - filled), empty),
    ]
}

fn next_escape_start(bytes: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i < bytes.len() {
        let b = bytes[i];
        if b == 0x1b || (b == 0xc2 && i + 1 < bytes.len() && (0x80..=0x9f).contains(&bytes[i + 1])) {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn consume_csi_bytes(bytes: &[u8], i: &mut usize) {
    while *i < bytes.len() && (0x20..=0x3f).contains(&bytes[*i]) {
        *i += 1;
    }
    if *i < bytes.len() && (0x40..=0x7e).contains(&bytes[*i]) {
        *i += 1;
    }
}

fn consume_string_bytes(bytes: &[u8], i: &mut usize, allow_bel: bool) {
    while *i < bytes.len() {
        if allow_bel && bytes[*i] == 0x07 {
            *i += 1;
            break;
        }
        if bytes[*i] == 0x1b && *i + 1 < bytes.len() && bytes[*i + 1] == b'\\' {
            *i += 2;
            break;
        }
        if bytes[*i] == 0xc2 && *i + 1 < bytes.len() && bytes[*i + 1] == 0x9c {
            *i += 2;
            break;
        }
        *i += 1;
    }
}

/// Remove 7-bit and 8-bit ANSI CSI/OSC/DCS/2-byte escape sequences without
/// leaving parameter bytes like `[32m`, `31m`, or `]0;title` behind.
/// Fast-paths escape-free text (including UTF-8 punctuation like `·`) with
/// zero allocation.
pub(crate) fn strip_ansi_escapes(text: &str) -> std::borrow::Cow<'_, str> {
    let bytes = text.as_bytes();
    let Some(first) = next_escape_start(bytes, 0) else {
        return std::borrow::Cow::Borrowed(text);
    };
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..first]);
    let mut i = first;
    while i < bytes.len() {
        let b = bytes[i];
        if b == 0x1b {
            i += 1;
            if i >= bytes.len() {
                break;
            }
            match bytes[i] {
                b'[' => {
                    i += 1;
                    consume_csi_bytes(bytes, &mut i);
                }
                b']' => {
                    i += 1;
                    consume_string_bytes(bytes, &mut i, true);
                }
                b'P' | b'X' | b'^' | b'_' => {
                    i += 1;
                    consume_string_bytes(bytes, &mut i, false);
                }
                b if (0x20..=0x7e).contains(&b) => {
                    i += 1;
                }
                _ => {}
            }
            continue;
        }
        if b == 0xc2 && i + 1 < bytes.len() && (0x80..=0x9f).contains(&bytes[i + 1]) {
            let c1 = bytes[i + 1];
            i += 2;
            match c1 {
                0x9b => consume_csi_bytes(bytes, &mut i),
                0x9d => consume_string_bytes(bytes, &mut i, true),
                0x90 | 0x98 | 0x9e | 0x9f => consume_string_bytes(bytes, &mut i, false),
                _ => {}
            }
            continue;
        }
        let next = next_escape_start(bytes, i).unwrap_or(bytes.len());
        out.push_str(&text[i..next]);
        i = next;
    }
    std::borrow::Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::SymbolPreset;

    fn text(spans: &[Span<'_>]) -> String {
        spans.iter().map(|span| span.content.as_ref()).collect()
    }

    #[test]
    fn a_split_row_fills_the_width_exactly_and_drops_the_right_side_first() {
        let line = split_row(
            vec![Span::raw("✓ read")],
            vec![Span::raw("0.2s")],
            20,
            Style::default(),
            "…",
        );
        assert_eq!(spans_width(&line.spans), 20);
        assert!(text(&line.spans).ends_with("0.2s"));

        let narrow = split_row(
            vec![Span::raw("✓ read crates/tui")],
            vec![Span::raw("0.2s")],
            18,
            Style::default(),
            "…",
        );
        assert_eq!(text(&narrow.spans).trim_end(), "✓ read crates/tui");
    }

    #[test]
    fn truncation_never_splits_a_wide_character() {
        let row = split_row(vec![Span::raw("한글한글한글")], vec![], 6, Style::default(), "…");
        assert_eq!(spans_width(&row.spans), 6);
        let cut = truncate_spans(vec![Span::raw("한글한글한글")], 6, "…");
        assert_eq!(text(&cut), "한글…");
        assert!(spans_width(&cut) <= 6);
        assert_eq!(truncate_text("한글한글", 5, "..."), "한...");
        assert_eq!(truncate_text("short", 10, "…"), "short");
    }

    #[test]
    fn every_phase_has_its_own_glyph_in_every_preset() {
        let phases = [
            Phase::Preparing,
            Phase::Running,
            Phase::Done,
            Phase::Failed,
            Phase::Waiting,
            Phase::Denied,
            Phase::Cancelled,
            Phase::Queued,
        ];
        for preset in [SymbolPreset::Unicode, SymbolPreset::Nerd] {
            let symbols = preset.symbols();
            let glyphs: Vec<&str> = phases
                .iter()
                .map(|phase| phase.glyph(&symbols, symbols.spinner[0]))
                .collect();
            let mut unique = glyphs.clone();
            unique.sort_unstable();
            unique.dedup();
            assert_eq!(unique.len(), glyphs.len(), "{preset:?}: {glyphs:?}");
        }
    }

    #[test]
    fn arrow_keys_are_spelled_out_only_where_the_preset_draws_no_arrows() {
        let ascii = SymbolPreset::Ascii.symbols();
        assert_eq!(
            key_names(" ↑↓ move · ↑/↓ scroll", &ascii),
            " up/down move · up/down scroll"
        );
        let unicode = SymbolPreset::Unicode.symbols();
        assert_eq!(key_names(" ↑↓ move", &unicode), " ↑↓ move");
    }

    #[test]
    fn a_progress_bar_keeps_its_width_and_rounds_up_a_started_task() {
        let symbols = SymbolPreset::Unicode.symbols();
        let bar = progress_bar(1, 12, 6, &symbols, Style::default(), Style::default());
        assert_eq!(text(&bar), "━─────");
        let empty = progress_bar(0, 0, 4, &symbols, Style::default(), Style::default());
        assert_eq!(text(&empty), "────");
    }

    #[test]
    fn strip_ansi_escapes_removes_csi_and_osc_while_keeping_korean_text() {
        assert_eq!(
            strip_ansi_escapes("\x1b[32m초록한글\x1b[0m \x1b]8;;https://example.com\x07링크\x1b]8;;\x1b\\"),
            "초록한글 링크"
        );
        assert_eq!(
            strip_ansi_escapes("\u{9b}31m팔비트\u{9b}0m \u{9d}8;;https://example.com\u{9c}링크\u{9d}8;;\u{9c} 끝"),
            "팔비트 링크 끝"
        );
        assert!(matches!(
            strip_ansi_escapes("idle · mock-fast"),
            std::borrow::Cow::Borrowed("idle · mock-fast")
        ));
    }

    #[test]
    fn truncate_text_strips_ansi_and_collapses_newlines_on_both_paths() {
        assert_eq!(truncate_text("\x1b[31m오류\x1b[0m\n둘째줄", 20, "…"), "오류 둘째줄");
        assert_eq!(truncate_text("\x1b[31m오류메시지\x1b[0m", 5, "…"), "오류…");

        let mut input = crate::input::Input::new();
        input.insert_text("\x1b[32m붙여넣기한글\x1b[0m");
        assert_eq!(input.text(), "붙여넣기한글");
        input.replace_range(0, 6, "\x1b[33m교체\x1b[0m", 0);
        assert_eq!(input.text(), "교체");
    }
}
