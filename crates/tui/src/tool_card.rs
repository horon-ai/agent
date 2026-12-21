//! The rail card one tool call is drawn as.
//!
//! A card is a rail in the colour of the call's phase, an optional tinted face
//! behind it, and rows indented after the rail: a header row (the phase's
//! glyph, the title, the argument when it fits, the state on the right), the
//! argument rows a header had no room for, a failure's message, the preview of
//! the output and the marker that says what the preview hides. Nothing closes
//! the card: the next block starts after one blank row.
//!
//! The state is always a glyph and a word as well as a colour. Optional parts of
//! the header go in a fixed order when the pane is narrow: the elapsed time,
//! then the tool name after an intent, then the argument summary (which moves
//! under the header), and the state word is never dropped.

use std::borrow::Cow;

use horon_agent_tool_types::Language;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::{
    COMMAND_KEY, CallRows, CardMeta, MAX_ARGUMENT_LINES, MAX_PREVIEW_CELLS, Retained, counted, display_error, one_line,
    push_elapsed, truncate_cells,
};
use crate::i18n::{self, ScreenKey, UiKey};
use crate::look::{self, Phase};
use crate::theme::changes::{self, RowStyle};
use crate::theme::{Symbols, Theme};
use crate::transcript::{Decision, TURN_ENDED, TURN_STOPPED, ToolCall, ToolState};
use crate::wrap::{self, Indented, Sides};

/// Columns a body row starts after the card's rail and its blank column.
const BODY: usize = 2;

/// Blank columns kept between the header's title and its state.
const GAP: usize = 2;

/// Which optional parts of the header are drawn, in the order they are given
/// up as the pane narrows: the elapsed time, then the tool name after an
/// intent.
#[derive(Clone, Copy)]
struct Parts {
    elapsed: bool,
    name: bool,
}

const PARTS: [Parts; 3] = [
    Parts {
        elapsed: true,
        name: true,
    },
    Parts {
        elapsed: false,
        name: true,
    },
    Parts {
        elapsed: false,
        name: false,
    },
];

/// What one call's card is drawn with.
struct Card<'a> {
    theme: &'a Theme,
    symbols: &'a Symbols,
    language: Language,
    rail: Style,
    face: Option<Color>,
    /// The sides of the header row: the rail and one blank column.
    sides: Sides,
    /// Columns the text of the header gets between the rail and the pane's edge.
    inner: usize,
    /// Columns the text of a body row gets.
    body_inner: usize,
}

impl Card<'_> {
    /// The sides of a body row on `face`: the header's, with the body indent
    /// in the blank columns.
    ///
    /// The indent is part of the sides rather than blanks at the start of the
    /// row, because a row that opens with blanks may be broken right after
    /// them when its first word is longer than the pane.
    fn body_sides(&self, face: Option<Color>) -> Sides {
        let mut sides = look::rail_sides(self.symbols, self.rail, face);
        sides.pad += BODY;
        sides
    }

    /// A row of the card's body, its continuation rows keeping `extra` columns.
    fn body(&self, spans: Vec<Span<'static>>, extra: usize) -> Indented {
        Indented::boxed(Line::from(spans), extra, self.body_sides(self.face))
    }

    fn muted(&self) -> Style {
        Style::default().fg(self.theme.core.muted)
    }

    /// `text` in the muted style, as one body row.
    fn quiet(&self, text: String) -> Indented {
        self.body(vec![Span::styled(text, self.muted())], 0)
    }

    /// `text` with a trailing cut mark written in the preset's own ellipsis.
    ///
    /// A preview is cut where it is stored, before any preset is known, so the
    /// mark it carries is the Unicode one; the ascii preset must not draw it.
    fn cut<'t>(&self, text: &'t str) -> Cow<'t, str> {
        match text.strip_suffix('…') {
            Some(stem) if self.symbols.ellipsis != "…" => Cow::Owned(format!("{stem}{}", self.symbols.ellipsis)),
            _ => Cow::Borrowed(text),
        }
    }

    /// A hint such as `ctrl+o expands`: the key the bindings name in the accent
    /// colour and the rest of the sentence quiet.
    fn hint(&self, key: &str, template: &str) -> Vec<Span<'static>> {
        let quiet = self.muted();
        let (before, after) = template.split_once("{key}").unwrap_or((template, ""));
        let mut spans = Vec::with_capacity(3);
        if !before.is_empty() {
            spans.push(Span::styled(before.to_string(), quiet));
        }
        spans.push(Span::styled(
            key.to_string(),
            Style::default().fg(self.theme.core.accent).add_modifier(Modifier::BOLD),
        ));
        if !after.is_empty() {
            spans.push(Span::styled(after.to_string(), quiet));
        }
        spans
    }
}

/// The phase a call is in, which is what picks its glyph, word and rail.
///
/// A running call is only preparing while the model is still writing its
/// arguments: the harness has not said it started executing and the arguments
/// are not yet a whole JSON value.
fn phase_of(call: &ToolCall, meta: &CardMeta) -> Phase {
    match &call.state {
        ToolState::Running if !call.executing && call.output.is_none() && !meta.complete => Phase::Preparing,
        ToolState::Running => Phase::Running,
        ToolState::Done => Phase::Done,
        ToolState::Failed(message) if message == TURN_STOPPED => Phase::Cancelled,
        ToolState::Failed(message) if message == TURN_ENDED => Phase::Ended,
        ToolState::Failed(_) => Phase::Failed,
        ToolState::Waiting(_) => Phase::Waiting,
        ToolState::Settled(Decision::Allowed | Decision::AllowedAlways, _) => Phase::Allowed,
        ToolState::Settled(Decision::Denied | Decision::Unanswered, _) => Phase::Denied,
    }
}

/// The word that names a call's state, in the reader's language.
fn state_word(call: &ToolCall, phase: Phase, language: Language) -> &'static str {
    match (phase, &call.state) {
        (Phase::Preparing, _) => i18n::screen(language, ScreenKey::ToolStatePreparing),
        (Phase::Cancelled, _) => i18n::screen(language, ScreenKey::ToolStateCancelled),
        (Phase::Ended, _) => i18n::screen(language, ScreenKey::ToolStateEnded),
        (_, ToolState::Running) => i18n::ui(language, UiKey::ToolStateRunning),
        (_, ToolState::Done) => i18n::ui(language, UiKey::ToolStateDone),
        (_, ToolState::Failed(_)) => i18n::ui(language, UiKey::ToolStateFailed),
        (_, ToolState::Waiting(_)) => i18n::ui(language, UiKey::ToolStateNeedsApproval),
        (_, ToolState::Settled(Decision::Allowed, _)) => i18n::ui(language, UiKey::ToolStateAllowed),
        (_, ToolState::Settled(Decision::AllowedAlways, _)) => i18n::ui(language, UiKey::ToolStateAllowedAlways),
        (_, ToolState::Settled(Decision::Denied, _)) => i18n::ui(language, UiKey::ToolStateDenied),
        (_, ToolState::Settled(Decision::Unanswered, _)) => i18n::ui(language, UiKey::ToolStateNotAnswered),
    }
}

/// The rows of one tool call's card, keeping a cut output as the text it came
/// from.
///
/// The header carries the phase's glyph, the title (the intent, the tool name,
/// or a skill read) and, when all of it fits, the argument; the right side says
/// what became of the call and how long it took. An argument that does not fit,
/// or that runs over several lines, is drawn under the header, and an `Output`
/// divider then separates it from what the call returned. A failure puts its
/// message on rows below, because the message is usually longer than the pane.
///
/// A call parked at the gate or decided there never ran, so it has no duration
/// and draws no output. A call with nothing to show yet is the header alone.
pub(crate) fn rows_with<'a>(
    call: &ToolCall,
    theme: &Theme,
    symbols: Symbols,
    width: u16,
    retained: Retained<'a>,
    spin: &'static str,
) -> CallRows<'a> {
    let meta = CardMeta::cached(call);
    let phase = phase_of(call, &meta);
    let rail = Style::default().fg(phase.rail_color(theme));
    let face = phase.face(theme);
    let sides = look::rail_sides(&symbols, rail, face);
    let card = Card {
        theme,
        symbols: &symbols,
        language: retained.language,
        rail,
        face,
        sides,
        inner: sides.inner(usize::from(width)),
        body_inner: card_body_inner(&symbols, usize::from(width)),
    };
    let settled = matches!(call.state, ToolState::Waiting(_) | ToolState::Settled(_, _));

    let (header, below) = header(&card, call, &meta, phase, retained.selected, spin);
    let mut rows = vec![Indented::boxed(header, 0, sides)];
    if let Some((key, value)) = below {
        argument_rows(&mut rows, &card, key, value);
    }

    // Only a failure that is not the turn's own ending has a message: a
    // cancelled or ended call says so in its state word.
    let error_text = match &call.state {
        ToolState::Failed(message) if phase == Phase::Failed => Some(message.as_str()),
        _ => None,
    };
    if let Some(message) = error_text {
        error_rows(&mut rows, &card, display_error(message));
    }

    // The change palette colours an added or removed line and leaves every
    // other row as the output's own quiet style. The row keeps its own sign
    // either way, so the colour is never the only thing that marks a change,
    // and a block without a diff keeps one style: a leading sign means a change
    // only inside a diff.
    let plain = card.muted();
    if let Some(text) = retained.text.filter(|_| !settled) {
        // An expanded call draws every row it kept. That is true even where the
        // preview would have repeated the failure text above it: the press was a
        // request for the output itself, not for the summary the card already
        // carries. The output stays a borrowed str: a row is made only where the
        // pane draws one.
        rows.push(divider(&card));
        return CallRows::Expanded(Box::new(super::Expanded {
            head: rows,
            text,
            style: RowStyle::for_theme(theme, plain, || changes::looks_like_diff_text(text)),
            sides: card.body_sides(face),
            foot: fold_row(&card, retained),
        }));
    }
    let output = call.output.as_ref().filter(|_| !settled);
    if let Some(output) = output {
        // A failed call's stored output is the failure text itself, so drawing
        // it again would say the same thing twice.
        // The failure row is cut with a marker, so the marker comes off before
        // the comparison: what is left must be a prefix of the message itself.
        let repeats_error = output.rows.first().is_some_and(|first| {
            let shown = first.trim_end_matches('…').trim();
            !shown.is_empty() && error_text.is_some_and(|message| message.contains(shown))
        });
        if !repeats_error {
            if below.is_some() {
                rows.push(divider(&card));
            }
            let style = RowStyle::for_theme(theme, plain, || changes::looks_like_diff(&output.rows));
            if let Some(edit) = output.edit.as_ref() {
                for row in edit.rows(theme, &symbols, retained.language) {
                    let sides = card.body_sides(row.face.or(face));
                    rows.push(Indented::boxed(row.line, row.indent, sides));
                }
            } else {
                for row in &output.rows {
                    let shown = card.cut(row).into_owned();
                    rows.push(card.body(vec![Span::styled(shown, style.of(row))], 0));
                }
            }
            if let Some(marker) = marker_row(&card, output, retained, style) {
                rows.push(marker);
            }
        }
    } else if phase == Phase::Done && !retained.previews_off {
        // Nothing came back, and the reader has not turned previews off: the
        // card says so rather than leaving a finished call looking unfinished.
        let none = i18n::screen(retained.language, ScreenKey::ToolNoOutput);
        rows.push(card.quiet(format!("({none})")));
    }
    CallRows::Built(rows)
}

/// The header row of a card, and the argument it had no room for.
///
/// The pieces that can be given up are measured first and the whole row is
/// built once: the elapsed time goes before the tool name after an intent, and
/// both go before the argument summary leaves the row for the rows below.
fn header<'m>(
    card: &Card<'_>,
    call: &ToolCall,
    meta: &'m CardMeta,
    phase: Phase,
    selected: bool,
    spin: &'static str,
) -> (Line<'static>, Option<&'m (&'static str, String)>) {
    let theme = card.theme;
    let symbols = card.symbols;
    let muted = card.muted();
    let glyph = phase.glyph(symbols, spin);
    let lead = wrap::drawn_width(glyph) + 1;
    let mut title_style = Style::default()
        .fg(theme.transcript.tool_title)
        .add_modifier(Modifier::BOLD);
    if selected {
        // The view decides which call the key acts on, so the card has to show
        // it even where the marker's key label does not fit on one row.
        title_style = title_style.add_modifier(Modifier::UNDERLINED);
    }

    // The right side: the state word in the phase's colour, then the time the
    // call took. A finished call says only the time, its glyph being the tick.
    // Neither a parked call nor a decided one ran, so neither has a duration.
    let settled = matches!(call.state, ToolState::Waiting(_) | ToolState::Settled(_, _));
    let word = (phase != Phase::Done).then(|| state_word(call, phase, card.language));
    let elapsed = call.duration_ms.filter(|_| !settled).map(|millis| {
        let mut text = String::new();
        push_elapsed(&mut text, millis);
        text
    });
    let right_width = |parts: Parts| {
        let word_width = word.map_or(0, wrap::drawn_width);
        let time = elapsed
            .as_ref()
            .filter(|_| parts.elapsed)
            .map_or(0, |text| text.len() + usize::from(word.is_some()));
        word_width + time
    };

    // The left side's pieces, as widths.
    let verb = i18n::screen(card.language, ScreenKey::ToolSkillRead);
    let (heading_width, name_extra) = if let Some(address) = &meta.skill {
        (wrap::drawn_width(verb) + 1 + wrap::drawn_width(address), 0)
    } else if let Some(intent) = &meta.intent {
        (
            wrap::drawn_width(intent),
            wrap::drawn_width(symbols.separator) + 2 + wrap::drawn_width(&meta.name),
        )
    } else {
        (wrap::drawn_width(&meta.name), 0)
    };
    // The argument stays on the header only when all of it fits there: a cut
    // command reads as a different command, so one that does not fit is drawn
    // whole under the header instead. A multi-line argument always goes below,
    // and so does a command that is still being written or run, which is drawn
    // highlighted there.
    let running_shell = matches!(phase, Phase::Preparing | Phase::Running);
    let summary = meta
        .primary
        .as_ref()
        .filter(|(key, value)| !value.contains('\n') && !(running_shell && *key == COMMAND_KEY))
        .map(|(_, value)| one_line(value));
    let summary_width = summary.as_deref().map_or(0, |text| GAP + wrap::drawn_width(text));
    let fits = |parts: Parts, with_summary: bool| {
        let name = if parts.name { name_extra } else { 0 };
        let left = lead + heading_width + name + if with_summary { summary_width } else { 0 };
        let right = right_width(parts);
        left + right + if right > 0 { GAP } else { 0 } <= card.inner
    };
    let in_title = summary
        .as_ref()
        .and_then(|_| PARTS.iter().copied().find(|parts| fits(*parts, true)));
    let parts = in_title
        .or_else(|| PARTS.iter().copied().find(|parts| fits(*parts, false)))
        .unwrap_or(PARTS[PARTS.len() - 1]);
    let below = meta.primary.as_ref().filter(|_| in_title.is_none());

    // Build the left side within what the right side leaves.
    let right_columns = right_width(parts);
    let room = card
        .inner
        .saturating_sub(right_columns + if right_columns > 0 { GAP } else { 0 })
        .saturating_sub(lead);
    let mut left = Vec::with_capacity(8);
    left.push(Span::styled(glyph, Style::default().fg(phase.color(theme))));
    left.push(Span::raw(" "));
    if let Some(address) = &meta.skill {
        // `✓ Read skill://name`, the verb in the title style and the address
        // in the warm colour a path gets.
        let verb_width = wrap::drawn_width(verb);
        left.push(Span::styled(verb, title_style));
        left.push(Span::raw(" "));
        let address = look::truncate_text(address, room.saturating_sub(verb_width + 1), symbols.ellipsis);
        left.push(Span::styled(
            address.into_owned(),
            Style::default().fg(theme.core.warning),
        ));
    } else if let Some(intent) = &meta.intent {
        // The purpose leads the header, as a heading: it says what the call was
        // for, and the tool name after it says how.
        let heading = look::truncate_text(intent, room, symbols.ellipsis);
        left.push(Span::styled(heading.into_owned(), title_style));
        if parts.name {
            left.push(Span::styled(format!(" {} ", symbols.separator), muted));
            left.push(Span::styled(meta.name.to_string(), muted.add_modifier(Modifier::BOLD)));
        }
    } else {
        let name = look::truncate_text(&meta.name, room, symbols.ellipsis);
        left.push(Span::styled(name.into_owned(), title_style));
    }
    if let Some(text) = summary.filter(|_| in_title.is_some()) {
        left.push(Span::raw(" ".repeat(GAP)));
        left.push(Span::styled(text, muted));
    }

    let mut right = Vec::with_capacity(3);
    if let Some(word) = word {
        right.push(Span::styled(word, Style::default().fg(phase.color(theme))));
    }
    if parts.elapsed
        && let Some(text) = elapsed
    {
        if word.is_some() {
            right.push(Span::raw(" "));
        }
        right.push(Span::styled(text, muted));
    }
    (
        look::split_row(left, right, card.inner, Style::default(), symbols.ellipsis),
        below,
    )
}

/// The rows of an argument the header had no room for.
///
/// A shell command is drawn under a `$ ` prompt with its later lines under the
/// first one's text, coloured by [`crate::shell_highlight`]; any other argument
/// is drawn as it is. Each line is cut to the preview's width and only the
/// first [`MAX_ARGUMENT_LINES`] are drawn, so a long script never pushes the
/// call's own result off the pane.
fn argument_rows(rows: &mut Vec<Indented>, card: &Card<'_>, key: &str, value: &str) {
    let text = Style::default().fg(card.theme.core.text);
    let muted = card.muted();
    let command = key == COMMAND_KEY;
    let extra = if command { 2 } else { 0 };
    let mut lines = value.lines();
    let mut at_command = true;
    for (index, line) in lines.by_ref().take(MAX_ARGUMENT_LINES).enumerate() {
        let shown = truncate_cells(line.trim_end(), MAX_PREVIEW_CELLS);
        let shown = card.cut(&shown);
        let mut spans = Vec::with_capacity(if command { 8 } else { 1 });
        if command {
            spans.push(Span::styled(if index == 0 { "$ " } else { "  " }, muted));
            let (words, next) = crate::shell_highlight::line(&shown, at_command, card.theme);
            at_command = next;
            spans.extend(words);
        } else {
            spans.push(Span::styled(shown.into_owned(), text));
        }
        rows.push(card.body(spans, extra));
    }
    let hidden = lines.count();
    if hidden > 0 {
        let more = counted(card.language, ScreenKey::ToolMoreLines, hidden);
        rows.push(card.body(
            vec![Span::styled(format!("{} {more}", card.symbols.ellipsis), muted)],
            extra,
        ));
    }
}

/// A failure's message, in the error colour, a line to a row.
fn error_rows(rows: &mut Vec<Indented>, card: &Card<'_>, message: &str) {
    let error = Style::default().fg(card.theme.core.error);
    let mut lines = message.lines();
    for line in lines.by_ref().take(MAX_ARGUMENT_LINES) {
        let shown = truncate_cells(line.trim_end(), MAX_PREVIEW_CELLS);
        rows.push(card.body(vec![Span::styled(card.cut(&shown).into_owned(), error)], 0));
    }
    let hidden = lines.count();
    if hidden > 0 {
        let more = counted(card.language, ScreenKey::ToolMoreLines, hidden);
        rows.push(card.body(
            vec![Span::styled(format!("{} {more}", card.symbols.ellipsis), error)],
            0,
        ));
    }
}

/// The row that names what follows: `Output`, then a rule to the pane's edge.
fn divider(card: &Card<'_>) -> Indented {
    let label = i18n::screen(card.language, ScreenKey::ToolOutputLabel);
    let label = look::truncate_text(label, card.body_inner, card.symbols.ellipsis);
    let used = wrap::drawn_width(&label) + 1;
    let fill = card.body_inner.saturating_sub(used) / wrap::drawn_width(card.symbols.rule).max(1);
    let mut spans = vec![Span::styled(label.into_owned(), card.muted())];
    if fill > 0 {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            card.symbols.rule.repeat(fill),
            Style::default().fg(card.theme.surface.dim),
        ));
    }
    card.body(spans, 0)
}

/// The columns of text a body row has on a pane `width` wide.
fn card_body_inner(symbols: &Symbols, width: usize) -> usize {
    let mut sides = look::rail_sides(symbols, Style::default(), None);
    sides.pad += BODY;
    sides.inner(width)
}

/// The row under an expanded output: the key that folds it, or a blank row of
/// the card where no key is bound.
fn fold_row(card: &Card<'_>, retained: Retained<'_>) -> Indented {
    let Some(key) = retained.key else {
        return Indented::boxed(Line::from(Span::raw("")), 0, card.sides);
    };
    let template = i18n::screen(card.language, ScreenKey::ToolCollapseHint);
    card.body(card.hint(&key.to_string(), template), 0)
}

/// The marker under a preview: what it hides, and the key that shows it.
///
/// A row cut at its right edge hides output with no rows to count, so the count
/// alone would say the preview is whole. A call whose text the client no longer
/// holds (it fell out of the window) gets no marker: a count promising a view
/// that is gone is worse than none.
///
/// The marker is one row in every state it is drawn in. The key label is added
/// only where the whole marker still fits on that one row, because the label
/// moves to a new call when the next output arrives and the card it leaves is
/// never measured again: a label that pushed the marker onto a second row would
/// shift a held view. The key keeps working where the hint is dropped.
fn marker_row(
    card: &Card<'_>,
    output: &crate::tool_line::OutputHead,
    retained: Retained<'_>,
    style: RowStyle,
) -> Option<Indented> {
    let language = card.language;
    let text = if output.edit.is_some() {
        retained
            .kept
            .then(|| i18n::screen(language, ScreenKey::ToolFullOutput).to_string())
    } else {
        match (output.hidden_rows(), retained.kept) {
            (0, false) => None,
            (0, true) => Some(i18n::screen(language, ScreenKey::ToolCut).to_string()),
            (hidden, _) => Some(counted(language, ScreenKey::ToolMoreLines, hidden)),
        }
    }?;
    let mut spans = vec![Span::styled(text, style.plain())];
    if let Some(key) = retained.key {
        let mut labelled = spans.clone();
        labelled.push(Span::styled(format!(" {} ", card.symbols.separator), style.plain()));
        let template = i18n::screen(language, ScreenKey::ToolExpandHint);
        labelled.extend(card.hint(&key.to_string(), template));
        if look::spans_width(&labelled) <= card.body_inner {
            spans = labelled;
        }
    }
    Some(card.body(spans, 0))
}

#[cfg(test)]
mod tests {
    use ratatui::style::Color;
    use unicode_width::UnicodeWidthStr;

    use super::*;
    use crate::keys::Key;
    use crate::theme::SymbolPreset;
    use crate::theme::depth::{ColorDepth, adapt};
    use crate::tool_line::{ArgsMemo, OutputHead, lines_with};
    use crate::wrap::FromEnd;

    const SPIN: &str = "⠋";

    fn call(state: ToolState, input: &str) -> ToolCall {
        ToolCall {
            call_id: "call-1".to_string(),
            name: "read".to_string(),
            state,
            input: input.to_string(),
            duration_ms: None,
            output: None,
            executing: true,
            args_memo: ArgsMemo::default(),
        }
    }

    fn rows(
        call: &ToolCall,
        theme: &Theme,
        preset: SymbolPreset,
        width: u16,
        retained: Retained<'_>,
    ) -> Vec<Line<'static>> {
        let built = lines_with(call, theme, preset.symbols(), width, retained, SPIN);
        wrap::Source::built(built).rows_from_end(width, FromEnd::new(0, usize::MAX))
    }

    fn text(line: &Line<'_>) -> String {
        line.spans.iter().map(|span| span.content.as_ref()).collect()
    }

    fn plain(call: &ToolCall, width: u16) -> Vec<String> {
        rows(
            call,
            &Theme::default(),
            SymbolPreset::Unicode,
            width,
            Retained::default(),
        )
        .iter()
        .map(text)
        .collect()
    }

    fn head(rows: &[&str], total: usize) -> OutputHead {
        OutputHead {
            rows: rows.iter().map(|row| (*row).to_string()).collect(),
            total_rows: total,
            edit: None,
        }
    }

    #[test]
    fn every_state_draws_its_own_glyph_and_word() {
        let mut done = call(ToolState::Done, "{}");
        done.duration_ms = Some(1500);
        done.output = Some(head(&["ok"], 1));
        let mut preparing = call(ToolState::Running, "{\"path\":\"src/ma");
        preparing.executing = false;
        let cases = [
            (preparing, "◌", "preparing"),
            (call(ToolState::Running, "{}"), SPIN, "running"),
            (done, "✓", "1.5s"),
            (call(ToolState::Failed("boom".into()), "{}"), "✕", "failed"),
            (call(ToolState::Waiting("id".into()), "{}"), "◷", "needs approval"),
            (
                call(ToolState::Settled(Decision::Allowed, "id".into()), "{}"),
                "•",
                "allowed",
            ),
            (
                call(ToolState::Settled(Decision::AllowedAlways, "id".into()), "{}"),
                "•",
                "allowed always",
            ),
            (
                call(ToolState::Settled(Decision::Denied, "id".into()), "{}"),
                "⊘",
                "denied",
            ),
            (
                call(ToolState::Settled(Decision::Unanswered, "id".into()), "{}"),
                "⊘",
                "not answered",
            ),
            (call(ToolState::Failed(TURN_STOPPED.into()), "{}"), "⊠", "cancelled"),
            (call(ToolState::Failed(TURN_ENDED.into()), "{}"), "⊖", "ended"),
        ];
        let mut seen = Vec::new();
        for (call, glyph, word) in cases {
            let header = plain(&call, 80).remove(0);
            assert!(header.contains(&format!("▌ {glyph} read")), "{header:?}");
            assert!(header.trim_end().ends_with(word), "{header:?} should end with {word}");
            seen.push((glyph, word));
        }
        let mut unique = seen.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), seen.len());
    }

    #[test]
    fn a_finished_call_without_output_says_so_unless_previews_are_off() {
        let finished = call(ToolState::Done, "{}");
        assert_eq!(plain(&finished, 40).last().unwrap().trim_end(), "▌   (no output)");
        let off = Retained {
            previews_off: true,
            ..Retained::default()
        };
        let drawn = rows(&finished, &Theme::default(), SymbolPreset::Unicode, 40, off);
        assert_eq!(drawn.len(), 1);
    }

    #[test]
    fn a_call_with_nothing_to_show_yet_is_the_header_alone() {
        let running = call(ToolState::Running, "{\"path\":\"src/main.rs\"}");
        let drawn = plain(&running, 60);
        assert_eq!(drawn.len(), 1);
        assert!(drawn[0].contains("read  src/main.rs"));
    }

    #[test]
    fn a_failure_shows_its_message_but_a_cancelled_call_does_not() {
        let failed = plain(&call(ToolState::Failed("no such file".into()), "{}"), 60);
        assert_eq!(failed[1].trim_end(), "▌   no such file");
        let stopped = plain(&call(ToolState::Failed(TURN_STOPPED.into()), "{}"), 60);
        assert_eq!(stopped.len(), 1);
    }

    #[test]
    fn the_message_row_is_in_the_error_colour_and_the_rail_in_the_phase_colour() {
        let theme = Theme::default();
        let drawn = rows(
            &call(ToolState::Failed("no such file".into()), "{}"),
            &theme,
            SymbolPreset::Unicode,
            60,
            Retained::default(),
        );
        let message = drawn[1]
            .spans
            .iter()
            .find(|span| span.content.contains("no such"))
            .unwrap();
        assert_eq!(message.style.fg, Some(theme.core.error));
        assert_eq!(drawn[1].spans[0].style.fg, Some(theme.transcript.tool_error));
        assert_eq!(drawn[1].spans[0].style.bg, Some(theme.surface.card_error));
    }

    #[test]
    fn a_narrow_pane_drops_the_elapsed_time_before_the_state_word() {
        let mut failed = call(ToolState::Failed("boom".into()), "{}");
        failed.duration_ms = Some(1200);
        let wide = plain(&failed, 60).remove(0);
        assert!(wide.trim_end().ends_with("failed 1.2s"), "{wide:?}");
        let narrow = plain(&failed, 18).remove(0);
        assert!(narrow.trim_end().ends_with("failed"), "{narrow:?}");
        assert!(!narrow.contains("1.2s"));
    }

    #[test]
    fn an_argument_that_does_not_fit_moves_under_the_header() {
        let long = "x".repeat(70);
        let drawn = plain(&call(ToolState::Done, &format!("{{\"path\":\"{long}\"}}")), 40);
        assert!(!drawn[0].contains('x'), "{drawn:?}");
        assert!(drawn[1].contains("xxxxxxxx"), "{drawn:?}");
    }

    #[test]
    fn no_row_is_wider_than_a_pane_twenty_columns_wide() {
        let theme = Theme::default();
        let mut done = call(
            ToolState::Failed("실패한 이유가 아주 길게 이어지는 한글 메시지입니다".into()),
            "{\"intent\":\"한글로 된 아주 긴 제목\",\"command\":\"echo 한글 한글 한글 한글 한글\"}",
        );
        done.duration_ms = Some(61_000);
        done.output = Some(head(&["가나다라마바사아자차카타파하 가나다라"], 9));
        for preset in [SymbolPreset::Unicode, SymbolPreset::Ascii] {
            for width in [20, 12, 10] {
                let retained = Retained {
                    kept: true,
                    key: Some(Key::parse("ctrl+o").unwrap()),
                    ..Retained::default()
                };
                for row in rows(&done, &theme, preset, width, retained) {
                    assert!(text(&row).width() <= usize::from(width), "{width}: {:?}", text(&row));
                }
            }
        }
    }

    #[test]
    fn a_4_kib_argument_and_a_4000_row_expansion_are_drawn() {
        let mut command = String::from("{\"command\":\"");
        crate::tool_line::append_input(&mut command, &"echo é ".repeat(900));
        let big = call(ToolState::Running, &command);
        let drawn = plain(&big, 50);
        assert!(drawn.iter().any(|row| row.contains("$ echo")));
        assert!(drawn.len() <= 9, "argument rows are capped, got {}", drawn.len());

        let output = (0..4000).map(|n| format!("row {n}\n")).collect::<String>();
        let mut done = call(ToolState::Done, "{}");
        done.output = crate::tool_line::cut_output(&output, 3);
        let retained = Retained {
            text: Some(&output),
            kept: true,
            selected: true,
            ..Retained::default()
        };
        let drawn = rows(&done, &Theme::default(), SymbolPreset::Unicode, 40, retained);
        assert_eq!(drawn.len(), 1 + 1 + 4000 + 1);
        assert_eq!(text(&drawn[2]).trim_end(), "▌   row 0");
    }

    #[test]
    fn the_marker_names_the_key_the_bindings_give_where_it_fits() {
        let mut done = call(ToolState::Done, "{}");
        done.output = Some(head(&["a", "b", "c"], 40));
        let retained = |key: &str| Retained {
            key: Some(Key::parse(key).unwrap()),
            kept: true,
            selected: true,
            ..Retained::default()
        };
        let theme = Theme::default();
        let wide = rows(&done, &theme, SymbolPreset::Unicode, 60, retained("ctrl+e"));
        assert_eq!(text(wide.last().unwrap()).trim_end(), "▌   +37 lines · ctrl+e expands");
        let narrow = rows(&done, &theme, SymbolPreset::Unicode, 22, retained("ctrl+e"));
        assert_eq!(text(narrow.last().unwrap()).trim_end(), "▌   +37 lines");
        assert_eq!(narrow.len(), wide.len());
    }

    #[test]
    fn a_marker_whose_key_moved_to_another_call_keeps_its_row() {
        let mut done = call(ToolState::Done, "{}");
        done.output = Some(head(&["a", "b", "c"], 40));
        let kept = Retained {
            kept: true,
            ..Retained::default()
        };
        let drawn = rows(&done, &Theme::default(), SymbolPreset::Unicode, 60, kept);
        assert_eq!(text(drawn.last().unwrap()).trim_end(), "▌   +37 lines");
    }

    #[test]
    fn a_parked_call_draws_no_output_and_no_duration() {
        let mut parked = call(ToolState::Waiting("id".into()), "{}");
        parked.duration_ms = Some(900);
        parked.output = Some(head(&["refused"], 1));
        let drawn = plain(&parked, 60);
        assert_eq!(drawn.len(), 1);
        assert!(!drawn[0].contains("0.9s"));
    }

    #[test]
    fn an_expanded_call_has_an_output_divider_and_names_the_key_that_folds_it() {
        let output = "one\ntwo\n";
        let mut done = call(ToolState::Done, "{\"command\":\"ls\\npwd\"}");
        done.output = crate::tool_line::cut_output(output, 1);
        let retained = Retained {
            text: Some(output),
            key: Some(Key::parse("ctrl+o").unwrap()),
            kept: true,
            selected: true,
            ..Retained::default()
        };
        let drawn: Vec<String> = rows(&done, &Theme::default(), SymbolPreset::Unicode, 30, retained)
            .iter()
            .map(text)
            .collect();
        assert!(drawn.iter().any(|row| row.starts_with("▌   Output ─")), "{drawn:#?}");
        assert_eq!(drawn.last().unwrap().trim_end(), "▌   ctrl+o folds");
    }

    #[test]
    fn the_selected_call_underlines_its_title() {
        let theme = Theme::default();
        let selected = Retained {
            selected: true,
            ..Retained::default()
        };
        let drawn = rows(
            &call(ToolState::Done, "{}"),
            &theme,
            SymbolPreset::Unicode,
            40,
            selected,
        );
        let title = drawn[0].spans.iter().find(|span| span.content == "read").unwrap();
        assert!(title.style.add_modifier.contains(Modifier::UNDERLINED));
    }

    #[test]
    fn a_skill_read_and_the_state_words_follow_the_language() {
        let mut skill = call(ToolState::Done, "{\"path\":\"skill://deploy\"}");
        skill.duration_ms = Some(300);
        let korean = Retained {
            language: Language::Ko,
            ..Retained::default()
        };
        let drawn = rows(&skill, &Theme::default(), SymbolPreset::Unicode, 60, korean);
        assert!(
            text(&drawn[0]).contains("✓ 읽기 skill://deploy"),
            "{:?}",
            text(&drawn[0])
        );
        let failed = call(ToolState::Failed(TURN_ENDED.into()), "{}");
        let drawn = rows(&failed, &Theme::default(), SymbolPreset::Unicode, 60, korean);
        assert!(text(&drawn[0]).trim_end().ends_with("종료됨"));
    }

    #[test]
    fn without_backgrounds_the_card_keeps_its_rail_and_draws_no_face() {
        let theme = adapt(&Theme::default(), ColorDepth::Ansi16);
        let drawn = rows(
            &call(ToolState::Failed("boom".into()), "{}"),
            &theme,
            SymbolPreset::Ascii,
            40,
            Retained::default(),
        );
        assert!(text(&drawn[0]).starts_with("| x read"), "{:?}", text(&drawn[0]));
        for row in &drawn {
            assert!(
                row.spans
                    .iter()
                    .all(|span| span.style.bg.is_none_or(|bg| bg == Color::Reset))
            );
        }
    }
}
