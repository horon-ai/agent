//! The boxed input dock: the draft inside a rounded box whose top border
//! carries the status segments and whose bottom border carries the hint.
//!
//! The box needs room: below [`MIN_HEIGHT`] rows or [`MIN_WIDTH`] columns the
//! frame falls back to the frameless dock, a status row above the draft and a
//! hint row below it, because a terminal that small cannot spare four columns
//! and two rows for a frame. Everything here is geometry and rows; the frame
//! decides which form to draw and where each part goes.

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::app::App;
use crate::i18n::{self, ScreenKey};
use crate::keys;
use crate::look;
use crate::theme::Symbols;

/// Rows the terminal needs for the boxed dock.
pub(crate) const MIN_HEIGHT: u16 = 14;

/// Columns the terminal needs for the boxed dock.
pub(crate) const MIN_WIDTH: u16 = 40;

/// Whether a terminal of this size draws the boxed dock.
pub(crate) fn is_boxed(area: Rect) -> bool {
    area.height >= MIN_HEIGHT && area.width >= MIN_WIDTH
}

/// Where the draft sits inside the dock, in either form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Metrics {
    /// The cells the marker and its gap take: what the draft rows pad to.
    pub draft_lead: u16,
    /// The cells every row spends before its text: what a click and the caret
    /// count from. In the box this includes the blank column inside the edge.
    pub lead: u16,
    /// The cells a row has for its text.
    pub text_width: u16,
    /// Columns from the dock's left edge to the draft's first column.
    pub inset_x: u16,
    /// Rows from the dock's top edge to the draft's first row.
    pub inset_y: u16,
}

/// The geometry of the dock `width` columns wide.
pub(crate) fn metrics(boxed: bool, width: u16, marker_width: u16) -> Metrics {
    let draft_lead = marker_width.saturating_add(1);
    if boxed {
        // The edge, a blank column, the marker and its gap, the text, a blank
        // column and the edge.
        Metrics {
            draft_lead,
            lead: draft_lead.saturating_add(1),
            text_width: width.saturating_sub(4).saturating_sub(draft_lead).max(1),
            inset_x: 1,
            inset_y: 1,
        }
    } else {
        Metrics {
            draft_lead,
            lead: draft_lead,
            text_width: width.saturating_sub(draft_lead).max(1),
            inset_x: 0,
            inset_y: 0,
        }
    }
}

/// How the box's edges are drawn.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Edge {
    pub symbols: Symbols,
    pub style: Style,
}

impl Edge {
    pub(crate) fn new(symbols: &Symbols, style: Style) -> Self {
        Self {
            symbols: *symbols,
            style,
        }
    }

    fn line(&self, count: usize) -> Span<'static> {
        Span::styled(self.symbols.border.horizontal.repeat(count), self.style)
    }
}

/// The top border: `╭─ <hidden above> ─ <status> ───── <right status> ─╮`.
///
/// `status` draws the status segments into the columns it is given. A gap it
/// leaves between its left and right groups is filled with the border's line,
/// so the segments sit in the border rather than on a row of their own.
pub(crate) fn top_border(
    width: u16,
    edge: Edge,
    hidden_above: Option<(String, Style)>,
    status: impl FnOnce(u16) -> Line<'static>,
) -> Line<'static> {
    let total = usize::from(width);
    let border = edge.symbols.border;
    let mut spans = vec![Span::styled(
        format!("{}{} ", border.top_left, border.horizontal),
        edge.style,
    )];
    // What the corners, the lines beside them and the blanks around the
    // status take.
    let mut room = total.saturating_sub(6);
    if let Some((text, style)) = hidden_above {
        let shown = look::truncate_text(&text, room, edge.symbols.ellipsis).into_owned();
        room = room.saturating_sub(look::spans_width(&[Span::raw(shown.clone())]));
        spans.push(Span::styled(shown, style));
        if room > 3 {
            spans.push(Span::styled(format!(" {} ", border.horizontal), edge.style));
            room -= 3;
        } else {
            spans.push(Span::raw(" "));
            room = room.saturating_sub(1);
        }
    }
    let line = status(u16::try_from(room).unwrap_or(u16::MAX));
    let used = look::spans_width(&line.spans);
    let gap = line.spans.iter().position(|span| {
        !span.content.is_empty() && span.style == Style::default() && span.content.chars().all(|c| c == ' ')
    });
    let drawn: usize = spans
        .iter()
        .map(|span| look::spans_width(std::slice::from_ref(span)))
        .sum();
    match gap {
        Some(at) => {
            let cells = look::spans_width(&line.spans[at..=at]);
            for (index, span) in line.spans.into_iter().enumerate() {
                if index != at {
                    spans.push(span);
                } else if cells >= 3 {
                    spans.push(Span::styled(" ", edge.style));
                    spans.push(edge.line(cells - 2));
                    spans.push(Span::styled(" ", edge.style));
                } else {
                    spans.push(Span::styled(" ".repeat(cells), edge.style));
                }
            }
            spans.push(Span::styled(
                format!(" {}{}", border.horizontal, border.top_right),
                edge.style,
            ));
        }
        None => {
            spans.extend(line.spans);
            // One blank after the segments, the line to the corner, the corner.
            let fill = total.saturating_sub(drawn + used + 2);
            spans.push(Span::styled(" ", edge.style));
            spans.push(edge.line(fill));
            spans.push(Span::styled(border.top_right, edge.style));
        }
    }
    Line::from(spans)
}

/// The bottom border: `╰──── <hint> ─╯`, the hint against the right corner.
///
/// A hint wider than the border has room for is cut with the ellipsis.
pub(crate) fn bottom_border(width: u16, edge: Edge, hint: Vec<Span<'static>>) -> Line<'static> {
    let total = usize::from(width);
    let border = edge.symbols.border;
    let hint = look::truncate_spans(hint, total.saturating_sub(6), edge.symbols.ellipsis);
    let hint_width = look::spans_width(&hint);
    if hint.is_empty() {
        return Line::from(vec![
            Span::styled(border.bottom_left, edge.style),
            edge.line(total.saturating_sub(2)),
            Span::styled(border.bottom_right, edge.style),
        ]);
    }
    let fill = total.saturating_sub(hint_width + 5);
    let mut spans = Vec::with_capacity(hint.len() + 5);
    spans.push(Span::styled(border.bottom_left, edge.style));
    spans.push(edge.line(fill));
    spans.push(Span::styled(" ", edge.style));
    spans.extend(hint);
    spans.push(Span::styled(
        format!(" {}{}", border.horizontal, border.bottom_right),
        edge.style,
    ));
    Line::from(spans)
}

/// The draft's rows between the box's sides, each padded to the box's width.
pub(crate) fn body_rows<'a>(rows: Vec<Line<'a>>, width: u16, edge: Edge) -> Vec<Line<'a>> {
    let inner = usize::from(width).saturating_sub(4);
    rows.into_iter()
        .map(|row| {
            let used = look::spans_width(&row.spans);
            let mut spans = Vec::with_capacity(row.spans.len() + 4);
            spans.push(Span::styled(format!("{} ", edge.symbols.border.vertical), edge.style));
            spans.extend(row.spans);
            spans.push(Span::raw(" ".repeat(inner.saturating_sub(used))));
            spans.push(Span::styled(format!(" {}", edge.symbols.border.vertical), edge.style));
            Line::from(spans)
        })
        .collect()
}

/// The chips the bottom border shows when no completion or voice hint does:
/// the submit key, the slash key and, while a turn runs, the interrupt key.
/// While a prompt waits, only the key that stops the turn does what it says.
///
/// A key the bindings no longer have gives no chip. Chips that do not fit
/// `room` columns are dropped from the right, so the send key stays.
pub(crate) fn hint_chips(app: &App, running: bool, room: usize) -> Vec<Span<'static>> {
    // An overlay or replay owns every key above the dock, so dock-border keys
    // would not run.
    if app.window_open() || app.replaying() {
        return Vec::new();
    }
    let lang = app.language;
    let key = |id: &str| app.bindings.first_key(id).map(|key| key.to_string());
    let mut chips: Vec<(String, &'static str)> = Vec::with_capacity(3);
    // A prompt holds the draft and takes the interrupt key for itself.
    let waits = app.prompt.is_some();
    if !waits {
        if let Some(submit) = key(keys::ids::APP_SUBMIT) {
            chips.push((submit, i18n::screen(lang, ScreenKey::HintSend)));
        }
        chips.push(("/".to_string(), i18n::screen(lang, ScreenKey::TipCommands)));
    }
    // Under a prompt, `APP_CANCEL` stops a running turn (`pending_turn`) only;
    // it does not stop a local shell when no turn is running (it would quit),
    // and any key bound in `Scope::Prompt` answers the prompt first.
    let stop = if waits {
        running
            .then(|| {
                app.bindings
                    .keys_for(keys::ids::APP_CANCEL)
                    .iter()
                    .find(|pressed| app.bindings.resolve(keys::Scope::Prompt, pressed).is_none())
                    .map(ToString::to_string)
            })
            .flatten()
    } else {
        (running || app.local_shell)
            .then(|| key(keys::ids::APP_INTERRUPT))
            .flatten()
    };
    if let Some(stop) = stop {
        chips.push((stop, i18n::screen(lang, ScreenKey::HintStop)));
    }
    loop {
        let borrowed: Vec<(&str, &str)> = chips.iter().map(|(key, label)| (key.as_str(), *label)).collect();
        let spans = look::key_chips(&borrowed, &app.theme);
        if chips.len() <= 1 || look::spans_width(&spans) <= room {
            return spans;
        }
        chips.pop();
    }
}
