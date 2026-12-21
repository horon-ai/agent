//! What a tool call's card says, and how it is drawn.
//!
//! The parts that can be wrong without a terminal live here as plain functions:
//! the argument summary taken from streamed JSON (which is incomplete by
//! construction while the call is still arriving), the cut that keeps a
//! finished call's output small, the elapsed-time wording, and truncation that
//! respects cell width instead of byte or character count. The transcript tests
//! pin these directly, and the renderer below is the only place a card's shape
//! is decided.

use std::borrow::Cow;
use std::time::Instant;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::keys::Key;
use crate::theme::changes::{self, RowStyle};
use crate::theme::symbols::Border;
use crate::theme::{Symbols, Theme};
use crate::transcript::{Decision, ToolCall, ToolState};
use crate::wrap::{self, Indented, Sides};

/// Preview rows kept by default, as `transcript.tool_output_lines` resolves.
pub const DEFAULT_OUTPUT_LINES: usize = 3;
/// Ceiling on kept rows: the setting is a preference, not a memory budget.
pub const MAX_OUTPUT_LINES: usize = 40;
/// Cells kept from one preview row; a single-line output can be megabytes.
pub const MAX_PREVIEW_CELLS: usize = 160;
/// Argument bytes kept while a call streams; the summary needs the first field.
pub const MAX_INPUT_BYTES: usize = 4096;
/// Lines of an argument the card shows under its title when the title has no
/// room for it; the rest are counted.
const MAX_ARGUMENT_LINES: usize = 6;

/// Columns a border row spends around its label: the corner and the line
/// before it, a space on each side of the label, and the closing corner.
const BORDER_COLUMNS: usize = 5;

/// The key whose value is drawn as a shell command, under a `$ ` prompt.
const COMMAND_KEY: &str = "command";

/// Keys whose value is the interesting argument, most specific first.
const PRIMARY_KEYS: &[&str] = &[
    "command",
    "file_path",
    "path",
    "pattern",
    "query",
    "url",
    "name",
    "prompt",
];

/// The head of a tool's output, kept so a finished line can preview it.
///
/// Only this much of the output is ever held: a tool may return megabytes, and
/// the transcript outlives the call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputHead {
    /// The first rows, each already cut to [`MAX_PREVIEW_CELLS`].
    pub rows: Vec<String>,
    /// How many rows the whole output had.
    pub total_rows: usize,
    pub(crate) edit: Option<Box<crate::edit_preview::EditPreview>>,
}

impl OutputHead {
    /// Rows the preview does not show.
    pub fn hidden_rows(&self) -> usize {
        self.total_rows.saturating_sub(self.rows.len())
    }
}

/// What the client kept of a call's output beyond the preview.
///
/// Gathered here rather than on the call so a line's shape stays the same in
/// every build: `key` is the key that expands the call, as the bindings in force
/// name it, and `text` is the whole output while the call is drawn expanded.
/// `kept` says the client still holds the text, which the marker needs even when
/// the call no longer names the key: a line that hid output keeps its count row
/// after the label moves to another call, so the two states take the same rows.
/// `selected` marks the call the expand key acts on, which is the one the view
/// shows.
#[derive(Debug, Clone, Copy, Default)]
pub struct Retained<'a> {
    /// The key that shows the rest of this call's output.
    pub key: Option<Key>,
    /// The whole output, when the call is drawn expanded.
    pub text: Option<&'a str>,
    /// Whether the client still holds this call's text.
    pub kept: bool,
    /// Whether this is the call the expand key acts on.
    pub selected: bool,
    /// UI language for status badges on this tool card.
    pub language: horon_agent_tool_types::Language,
}

/// Append streamed argument bytes, stopping at [`MAX_INPUT_BYTES`].
///
/// The cap is on bytes because that is what the buffer costs, and it is applied
/// at a character boundary so a truncated buffer stays valid UTF-8.
pub fn append_input(input: &mut String, delta: &str) {
    let room = MAX_INPUT_BYTES.saturating_sub(input.len());
    if room == 0 {
        return;
    }
    if delta.len() <= room {
        input.push_str(delta);
        return;
    }
    let cut = floor_char_boundary(delta, room);
    input.push_str(&delta[..cut]);
}

fn floor_char_boundary(text: &str, index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    let mut cut = index;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    cut
}

/// The one argument worth showing after the tool name.
///
/// While a call is streaming its input is incomplete JSON, so a failed parse is
/// the normal case rather than an error: the first string field is read out of
/// the bytes seen so far.
pub fn summarize(input: &str) -> Option<String> {
    primary(input).map(|(_, value)| one_line(&value))
}

/// The dispatcher a deferred tool is called through.
const TOOLBOX: &str = "toolbox";

/// Everything a card's title and argument rows need from a [`ToolCall`],
/// extracted in one pass with at most one JSON parse.
///
/// A `toolbox run` is drawn as the tool it ran, because "toolbox" says nothing
/// about what happened: `toolbox {"action":"run","tool":"agentgrep",...}` is an
/// `agentgrep` card with the run's `args` as its arguments. The purpose is the
/// `intent` the model wrote, on the call or inside the arguments it ran.
///
/// A skill read is drawn as `✓ Read skill://name`: `read` names the address
/// itself; `manage_skill` (`skill_manage` in sessions recorded before the
/// rename) loads by name, and `load` is its default action.
#[derive(Clone)]
struct CardMeta<'a> {
    name: Cow<'a, str>,
    intent: Option<String>,
    skill: Option<String>,
    primary: Option<(&'static str, String)>,
}

impl<'a> CardMeta<'a> {
    fn of(call: &'a ToolCall) -> Self {
        if call.input.trim().is_empty() {
            return Self {
                name: Cow::Borrowed(call.name.as_str()),
                intent: None,
                skill: None,
                primary: None,
            };
        }
        // A call still streaming is unfinished JSON, which the scan branch reads.
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&call.input) {
            return Self::from_value(call.name.as_str(), value);
        }
        Self::from_partial(call.name.as_str(), &call.input)
    }

    fn from_value(call_name: &'a str, value: serde_json::Value) -> Self {
        let mut intent = string_field(&value, "intent");
        let mut name = Cow::Borrowed(call_name);
        let mut target = value;
        if call_name == TOOLBOX
            && let Some(inner) = string_field(&target, "tool")
        {
            name = Cow::Owned(inner);
            if let serde_json::Value::Object(mut outer) = target {
                if let Some(args) = outer.remove("args") {
                    if intent.is_none() {
                        intent = string_field(&args, "intent");
                    }
                    target = args;
                } else {
                    target = serde_json::Value::Object(outer);
                }
            }
        }
        let mut skill = None;
        if matches!(name.as_ref(), "manage_skill" | "skill_manage")
            && let serde_json::Value::Object(fields) = &target
        {
            let action = fields.get("action").and_then(serde_json::Value::as_str);
            if !action.is_some_and(|action| action != "load")
                && let Some(skill_name) = fields
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .map(one_line)
                    .filter(|text| !text.is_empty())
            {
                skill = Some(format!("skill://{skill_name}"));
            }
        }
        let mut primary = if skill.is_none()
            && let serde_json::Value::Object(mut fields) = target
        {
            primary_from_map(&mut fields)
        } else {
            None
        };
        if name.as_ref() == "read"
            && let Some((_, ref value)) = primary
            && value.trim_start().starts_with("skill://")
        {
            skill = Some(one_line(value));
            primary = None;
        }
        Self {
            name,
            intent,
            skill,
            primary,
        }
    }

    fn from_partial(call_name: &'a str, input: &str) -> Self {
        let intent = scan_string(input, "intent")
            .map(|text| one_line(&text))
            .filter(|text| !text.is_empty());
        let mut name = Cow::Borrowed(call_name);
        if call_name == TOOLBOX
            && let Some(inner) = scan_string(input, "tool")
                .map(|text| one_line(&text))
                .filter(|text| !text.is_empty())
        {
            // Still streaming: the name arrives before the arguments.
            name = Cow::Owned(inner);
        }
        let mut skill = None;
        if matches!(name.as_ref(), "manage_skill" | "skill_manage") {
            let action = scan_string(input, "action");
            if !action.as_deref().is_some_and(|action| action != "load") {
                skill = scan_string(input, "name")
                    .map(|text| one_line(&text))
                    .filter(|text| !text.is_empty())
                    .map(|text| format!("skill://{text}"));
            }
        }
        let mut primary = if skill.is_none() {
            primary_from_partial(input)
        } else {
            None
        };
        if name.as_ref() == "read"
            && let Some((_, ref value)) = primary
            && value.trim_start().starts_with("skill://")
        {
            skill = Some(one_line(value));
            primary = None;
        }
        Self {
            name,
            intent,
            skill,
            primary,
        }
    }
}

fn string_field(value: &serde_json::Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(one_line)
        .filter(|text| !text.is_empty())
}

fn primary_from_map(fields: &mut serde_json::Map<String, serde_json::Value>) -> Option<(&'static str, String)> {
    // The parsed map is dropped by the caller, so the value is moved out of it
    // rather than copied.
    let key = *PRIMARY_KEYS
        .iter()
        .find(|key| matches!(fields.get(**key), Some(serde_json::Value::String(_))))?;
    match fields.remove(key) {
        Some(serde_json::Value::String(value)) if value.split_whitespace().next().is_some() => Some((key, value)),
        _ => None,
    }
}

fn primary_from_partial(input: &str) -> Option<(&'static str, String)> {
    PRIMARY_KEYS
        .iter()
        .find_map(|key| scan_string(input, key).map(|value| (*key, value)))
        .filter(|(_, value)| value.split_whitespace().next().is_some())
}

/// The interesting argument as the call wrote it, and the key it came from.
fn primary(input: &str) -> Option<(&'static str, String)> {
    if input.trim().is_empty() {
        return None;
    }
    if let Ok(serde_json::Value::Object(mut fields)) = serde_json::from_str::<serde_json::Value>(input) {
        primary_from_map(&mut fields)
    } else {
        primary_from_partial(input)
    }
}

/// Read `"key": "value"` out of possibly unfinished JSON.
fn scan_string(input: &str, key: &str) -> Option<String> {
    if key.is_empty() {
        return None;
    }
    let bytes = input.as_bytes();
    let mut from = 0;
    while let Some(found) = input[from..].find(key) {
        let key_start = from + found;
        let key_end = key_start + key.len();
        if key_start > 0 && bytes[key_start - 1] == b'"' && bytes.get(key_end) == Some(&b'"') {
            let after = key_end + 1;
            from = after;
            let rest = input[after..].trim_start();
            let Some(rest) = rest.strip_prefix(':') else {
                continue;
            };
            let rest = rest.trim_start();
            let Some(rest) = rest.strip_prefix('"') else {
                continue;
            };
            return Some(unescape_partial(rest));
        }
        from = key_end;
    }
    None
}

/// Unescape a value that may end mid-escape or mid-string.
fn unescape_partial(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => break,
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some(other) => out.push(other),
                None => break,
            },
            other => out.push(other),
        }
    }
    out
}

/// Collapse whitespace so a value with newlines stays on one line.
fn one_line(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for word in value.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Keep at most `lines` rows of `output` and count the rows it had.
///
/// `None` when nothing will be drawn: the setting is off, or the tool produced
/// no output at all.
pub fn cut_output(output: &str, lines: usize) -> Option<OutputHead> {
    let keep = lines.min(MAX_OUTPUT_LINES);
    if keep == 0 {
        return None;
    }
    let mut rows = Vec::new();
    let mut total_rows = 0usize;
    for row in output.lines() {
        total_rows += 1;
        if rows.len() < keep {
            if rows.is_empty() {
                rows.reserve(keep);
            }
            rows.push(truncate_cells(row, MAX_PREVIEW_CELLS));
        }
    }
    if total_rows == 0 {
        return None;
    }
    Some(OutputHead {
        rows,
        total_rows,
        edit: None,
    })
}

pub(crate) fn cut_tool_output(name: &str, input: &str, output: &str, lines: usize) -> Option<OutputHead> {
    let mut head = cut_output(output, lines)?;
    // Replayed or truncated toolbox arguments may be unreadable. Only a
    // verified built-in run receives the structured card; otherwise show raw output.
    let dispatched = if name == TOOLBOX
        && output.contains("File diff:")
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(input)
        && value["action"].as_str() == Some("run")
    {
        string_field(&value, "tool")
    } else {
        None
    };
    head.edit = crate::edit_preview::collect(dispatched.as_deref().unwrap_or(name), output, lines);
    Some(head)
}

pub(crate) fn preview_for(name: &str, input: &str, output: Option<&str>, lines: usize) -> (Option<OutputHead>, bool) {
    let head = output.and_then(|text| cut_tool_output(name, input, text, lines));
    let hides = output
        .zip(head.as_ref())
        .is_some_and(|(text, head)| crate::tool_expand::cut(text, head));
    (head, hides)
}

/// `text` cut to at most `width` cells, with a trailing `…` when it was cut.
///
/// A wide character that would overflow starts nothing: the cut lands before it
/// rather than splitting it, so the result is always valid text of a known
/// display width.
pub fn truncate_cells(text: &str, width: usize) -> String {
    let width = width.max(1);
    if text.bytes().all(|byte| (0x20..=0x7e).contains(&byte)) {
        if text.len() <= width {
            return text.to_string();
        }
        let budget = width - 1;
        let mut out = String::with_capacity(budget + '…'.len_utf8());
        out.push_str(&text[..budget]);
        out.push('…');
        return out;
    }
    if text.width() <= width {
        return text.to_string();
    }
    let budget = width - 1;
    let mut used = 0;
    let mut out = String::new();
    for ch in text.chars() {
        let cells = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cells > budget {
            break;
        }
        used += cells;
        out.push(ch);
    }
    out.push('…');
    out
}

/// The wording the approval gate refuses a call with.
///
/// The request id in it is how a parked prompt pairs itself with this line, so
/// the sentence is stored whole and cannot be shortened at the source. A
/// recording reads this too: a call the gate held is an approval matter, and
/// the default recording leaves those out.
pub(crate) const GATE_REFUSAL: &str = "needs approval before it runs";
/// What that refusal is drawn as: one phrase, because the prompt beside it
/// already asks the question and three rows of the same words push the rest of
/// the conversation off the pane.
const GATE_REFUSAL_DISPLAY: &str = "needs approval";

/// What a failure says on screen, which is not always what it stores.
fn display_error(message: &str) -> &str {
    if message.contains(GATE_REFUSAL) {
        GATE_REFUSAL_DISPLAY
    } else {
        message
    }
}

/// How long a call took, in the shortest form that stays readable.
pub fn format_elapsed(millis: u64) -> String {
    let mut out = String::with_capacity(12);
    push_elapsed(&mut out, millis);
    out
}

/// Append `value` in base 10 directly into `out`.
pub(crate) fn push_u64(out: &mut String, mut value: u64) {
    let mut digits = [0u8; 20];
    let mut start = digits.len();
    loop {
        start -= 1;
        digits[start] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    for &byte in &digits[start..] {
        out.push(byte as char);
    }
}

/// Append [`format_elapsed`]'s representation directly into `out`.
pub(crate) fn push_elapsed(out: &mut String, millis: u64) {
    if millis < 60_000 {
        use std::fmt::Write as _;
        if write!(out, "{:.1}s", millis as f64 / 1000.0).is_err() {
            // `fmt::Write` for `String` is infallible.
        }
        return;
    }
    let minutes = millis / 60_000;
    let seconds = (millis % 60_000) / 1000;
    push_u64(out, minutes);
    out.push_str("m ");
    out.push((b'0' + (seconds / 10) as u8) as char);
    out.push((b'0' + (seconds % 10) as u8) as char);
    out.push('s');
}

/// The rows one tool call occupies on a pane `width` columns wide.
///
/// The rows are the ones the pane draws, already broken at the width.
pub fn lines(call: &ToolCall, theme: &Theme, symbols: Symbols, width: u16, spin: &'static str) -> Vec<Line<'static>> {
    wrap::Source::built(lines_with(call, theme, symbols, width, Retained::default(), spin))
        .rows_from_end(width, wrap::FromEnd::new(0, usize::MAX))
}

/// The lines of one tool call's card, with the output the client kept for it.
///
/// An expanded call is drawn as its whole output rather than as the preview, and
/// its rows are left as the tool wrote them: the card wraps them, so a column
/// that lines up in the tool's own output still lines up on screen.
pub fn lines_with(
    call: &ToolCall,
    theme: &Theme,
    symbols: Symbols,
    width: u16,
    retained: Retained<'_>,
    spin: &'static str,
) -> Vec<Indented> {
    match rows_with(call, theme, symbols, width, retained, spin) {
        CallRows::Built(rows) => rows,
        CallRows::Expanded {
            mut head,
            text,
            style,
            sides,
            foot,
        } => {
            // The whole output, one row at a time: a caller that draws it builds
            // every row, which is what the pane avoids by keeping the text.
            for row in text.lines() {
                head.push(Indented::boxed(
                    Line::from(Span::styled(row.to_string(), style.of(row))),
                    0,
                    sides,
                ));
            }
            head.push(foot);
            head
        }
    }
}

/// The lines one tool call occupies, before the whole output is expanded into
/// them.
///
/// A cut output drawn in full is the one case where the lines are not all
/// built: it is one line per row of the output, and the pane shows only the
/// rows near its end, so [`CallRows::Expanded`] hands over the text instead and
/// the pane makes the rows it draws.
pub(crate) enum CallRows<'a> {
    /// Every line is built: the title, the argument, a failure, the preview and
    /// its marker, and the closing row.
    Built(Vec<Indented>),
    /// The lines above the output, the output itself, and the closing row.
    Expanded {
        /// The lines above the output: the title, the argument, and a
        /// failure's message.
        head: Vec<Indented>,
        /// The whole kept output, one row per line.
        text: &'a str,
        /// The style every output row is drawn in, or the styles that tell an
        /// added line and a removed one apart.
        style: RowStyle,
        /// The card's sides, which every output row is drawn between.
        sides: Sides,
        /// The card's closing row.
        foot: Indented,
    },
}

/// Pre-built horizontal bar runs borrowed by [`Card::rule`] for panes up to
/// this wide without heap allocation.
const HORIZ_COLUMNS: usize = 256;

const HORIZ_ASCII: &str = match std::str::from_utf8(&[b'-'; HORIZ_COLUMNS]) {
    Ok(dashes) => dashes,
    Err(_) => "",
};

const HORIZ_ROUNDED_BYTES: [u8; HORIZ_COLUMNS * 3] = {
    let mut buf = [0u8; HORIZ_COLUMNS * 3];
    let mut i = 0;
    while i < HORIZ_COLUMNS {
        buf[i * 3] = 0xe2;
        buf[i * 3 + 1] = 0x94;
        buf[i * 3 + 2] = 0x80;
        i += 1;
    }
    buf
};

const HORIZ_ROUNDED: &str = match std::str::from_utf8(&HORIZ_ROUNDED_BYTES) {
    Ok(bars) => bars,
    Err(_) => "",
};

/// `fill` repetitions of a border's horizontal glyph, borrowed when it fits.
fn horizontal_fill(line: &'static str, fill: usize) -> Cow<'static, str> {
    if line == "─"
        && let Some(slice) = HORIZ_ROUNDED.get(..fill.saturating_mul(3))
    {
        return Cow::Borrowed(slice);
    }
    if line == "-"
        && let Some(slice) = HORIZ_ASCII.get(..fill)
    {
        return Cow::Borrowed(slice);
    }
    Cow::Owned(line.repeat(fill))
}

/// The box one card is drawn in.
struct Card {
    /// The glyphs of the box.
    border: Border,
    /// The style of every part of the box.
    edge: Style,
    /// The pane's width, which every border row fills exactly.
    width: usize,
}

impl Card {
    /// The sides every row between the top and the bottom is drawn between.
    fn sides(&self) -> Sides {
        Sides::boxed(self.border.vertical, self.edge)
    }

    /// `line` inside the card, its continuation rows keeping `indent` columns.
    fn boxed(&self, line: Line<'static>, indent: usize) -> Indented {
        Indented::boxed(line, indent, self.sides())
    }

    /// Columns a border row's label may take.
    fn label_budget(&self) -> usize {
        self.width.saturating_sub(BORDER_COLUMNS + 1)
    }

    /// A border row: `open`, the line with `label` near its start, and `close`.
    ///
    /// The row is exactly the pane's width whenever the label fits its budget,
    /// so the closing corner lines up with the sides of the rows between.
    fn rule(&self, open: &'static str, close: &'static str, label: Vec<Span<'static>>) -> Indented {
        let line = self.border.horizontal;
        let line_width = line.width();
        let mut used = open.width() + line_width + close.width();
        let mut spans = Vec::with_capacity(label.len() + 6);
        spans.push(Span::styled(open, self.edge));
        spans.push(Span::styled(line, self.edge));
        if !label.is_empty() {
            used += 2 + label.iter().map(|span| wrap::drawn_width(&span.content)).sum::<usize>();
            spans.push(Span::raw(" "));
            spans.extend(label);
            spans.push(Span::raw(" "));
        }
        let fill = self.width.saturating_sub(used) / line_width.max(1);
        if fill > 0 {
            spans.push(Span::styled(horizontal_fill(line, fill), self.edge));
        }
        spans.push(Span::styled(close, self.edge));
        Indented::plain(Line::from(spans))
    }
}

/// The lines of one tool call's card, keeping a cut output as the text it came
/// from.
///
/// The title row carries the outcome's glyph, the name and, when it fits, the
/// argument. An argument that does not fit, or that runs over several lines,
/// is drawn under the title instead, and an `Output` divider separates it from
/// what the call returned. A failure puts its message on the rows below the
/// title: the message is usually longer than the pane. The closing row says
/// what became of the call and how long it took.
///
/// A running call with nothing to show inside the card yet is the exception:
/// it is one status line, `◐ title · running`, until it has.
pub(crate) fn rows_with<'a>(
    call: &ToolCall,
    theme: &Theme,
    symbols: Symbols,
    width: u16,
    retained: Retained<'a>,
    spin: &'static str,
) -> CallRows<'a> {
    // The frame of the turning mark this draw shows; the card's redesign
    // reads it for a running call.
    let _ = spin;
    // A call the approval gate refused never ran, so it is never drawn as a
    // failure: it waits under the in-progress glyph, and once the request is
    // decided it says what the answer was. The dot is the quietest marker the
    // client has and it is not the tick of a call that ran.
    let (glyph, color) = match &call.state {
        ToolState::Running | ToolState::Waiting(_) => (symbols.tool_running, theme.transcript.tool_running),
        ToolState::Done => (symbols.tool_done, theme.transcript.tool_done),
        ToolState::Failed(_) => (symbols.tool_error, theme.transcript.tool_error),
        ToolState::Settled(Decision::Allowed | Decision::AllowedAlways, _) => (symbols.bullet, theme.transcript.notice),
        ToolState::Settled(Decision::Denied | Decision::Unanswered, _) => {
            (symbols.tool_error, theme.transcript.tool_error)
        }
    };
    // A card that did not get what it asked for is boxed in the error colour,
    // so a failure is found by scanning the edges, not by reading every title.
    // A running card is boxed in the running colour, so the call still at work
    // stands out from the finished ones around it.
    let failed = matches!(
        call.state,
        ToolState::Failed(_) | ToolState::Settled(Decision::Denied | Decision::Unanswered, _)
    );
    let running = matches!(call.state, ToolState::Running);
    let card = Card {
        border: symbols.border,
        edge: Style::default().fg(if failed || running { color } else { theme.core.border }),
        width: usize::from(width),
    };
    let muted = Style::default().fg(theme.core.muted);
    // Neither a parked call nor a decided one ran, so neither has a duration,
    // and neither previews the refusal the harness echoed back as output.
    let settled = matches!(call.state, ToolState::Waiting(_) | ToolState::Settled(_, _));

    let mut name = Style::default()
        .fg(theme.transcript.tool_title)
        .add_modifier(Modifier::BOLD);
    if retained.selected {
        // The view decides which call the key acts on, so the card has to show
        // it even where the marker's key label does not fit on one row.
        name = name.add_modifier(Modifier::UNDERLINED);
    }
    let look = TitleLook {
        glyph,
        glyph_style: Style::default().fg(color),
        name,
        muted,
        address: Style::default().fg(theme.core.warning),
    };
    let meta = CardMeta::of(call);
    // A running call with nothing inside its card yet (a `wait`, or a call whose
    // argument fits the title) is one status line rather than a box with nothing
    // between its edges, the way a pending call reads in omp. The glyph keeps the
    // column a card's glyph sits in, so titles still line up down the pane, and
    // the line becomes the card once the call has something to show.
    let mut force_below = false;
    if running && call.output.is_none() && retained.text.is_none() {
        let mut status = tool_state_label(&call.state, retained.language).to_string();
        if let Some(millis) = call.duration_ms {
            status.push(' ');
            push_elapsed(&mut status, millis);
        }
        let pad = card.border.top_left.width() + card.border.horizontal.width() + 1;
        let budget = card.width.saturating_sub(pad + 3 + status.width());
        if budget > look.glyph.width() + 1 {
            let (title, below) = title_spans(meta.clone(), &look, budget, running, false);
            if below.is_none() {
                let mut spans = Vec::with_capacity(title.len() + 3);
                spans.push(Span::raw(" ".repeat(pad)));
                spans.extend(title);
                spans.push(Span::styled(" · ", muted));
                spans.push(Span::styled(status, look.glyph_style));
                return CallRows::Built(vec![Indented::plain(Line::from(spans))]);
            }
            // The argument needs a row of its own, so the card is drawn, and
            // the argument stays below the title even where the card's wider
            // title would hold it: a box around nothing is what this avoids.
            force_below = true;
        }
    }
    let (title, below) = title_spans(meta, &look, card.label_budget(), running, force_below);
    let mut rows = vec![card.rule(card.border.top_left, card.border.top_right, title)];

    if let Some((key, value)) = &below {
        argument_rows(&mut rows, &card, key, value, theme, muted);
    }
    let divider = |rows: &mut Vec<Indented>| {
        if below.is_some() {
            rows.push(card.rule(
                card.border.tee_left,
                card.border.tee_right,
                vec![Span::styled("Output", muted)],
            ));
        }
    };

    let mut error_text: Option<&str> = None;
    if let ToolState::Failed(message) = &call.state {
        error_text = Some(message.as_str());
        divider(&mut rows);
        rows.push(card.boxed(
            Line::from(Span::styled(
                truncate_cells(display_error(message), MAX_PREVIEW_CELLS),
                Style::default().fg(color),
            )),
            0,
        ));
    }
    let failure_divided = error_text.is_some();

    // A finished call's title already carries its tick, so its closing row says
    // only how long it took, in the muted grey that reads above the border but
    // below the content. Every other outcome keeps its word in its own colour.
    let (status, status_style) = match (&call.state, call.duration_ms) {
        (ToolState::Done, Some(millis)) => {
            let mut elapsed = String::new();
            push_elapsed(&mut elapsed, millis);
            (elapsed, muted)
        }
        (ToolState::Done, None) => (String::new(), muted),
        _ => {
            let mut status = tool_state_label(&call.state, retained.language).to_string();
            if !settled && let Some(millis) = call.duration_ms {
                status.push(' ');
                push_elapsed(&mut status, millis);
            }
            (status, Style::default().fg(color))
        }
    };
    // A status that already fits is drawn as it is, without a second copy.
    let budget = card.label_budget();
    let status = if status.width() <= budget.max(1) {
        status
    } else {
        truncate_cells(&status, budget)
    };
    let label = if status.is_empty() {
        Vec::new()
    } else {
        vec![Span::styled(status, status_style)]
    };
    let foot = card.rule(card.border.bottom_left, card.border.bottom_right, label);

    // The change palette colours an added or removed line and leaves every
    // other row as the output's own quiet style. The row keeps its own sign
    // either way, so the colour is never the only thing that marks a change,
    // and a block without a diff keeps one style: a leading sign means a change
    // only inside a diff.
    let plain = Style::default().fg(theme.transcript.notice);
    if let Some(text) = retained.text.filter(|_| !settled) {
        // An expanded call draws every row it kept. That is true even where the
        // preview would have repeated the failure text above it: the press was a
        // request for the output itself, not for the summary the card already
        // carries. The output stays a borrowed str: a row is made only where the
        // pane draws one.
        if !failure_divided {
            divider(&mut rows);
        }
        return CallRows::Expanded {
            head: rows,
            text,
            style: RowStyle::for_theme(theme, plain, || changes::looks_like_diff_text(text)),
            sides: card.sides(),
            foot,
        };
    }
    if let Some(output) = call.output.as_ref().filter(|_| !settled) {
        // A failed call's stored output is the failure text itself, so drawing
        // it again would say the same thing twice.
        // The failure row is cut with a marker, so the marker comes off before
        // the comparison: what is left must be a prefix of the message itself.
        let repeats_error = output.rows.first().is_some_and(|first| {
            let shown = first.trim_end_matches('…').trim();
            !shown.is_empty() && error_text.is_some_and(|message| message.contains(shown))
        });
        if !repeats_error {
            if !failure_divided {
                divider(&mut rows);
            }
            let style = RowStyle::for_theme(theme, plain, || changes::looks_like_diff(&output.rows));
            if let Some(edit) = output.edit.as_ref() {
                for line in edit.lines(theme) {
                    rows.push(card.boxed(line, 0));
                }
            } else {
                for row in &output.rows {
                    rows.push(card.boxed(Line::from(Span::styled(row.clone(), style.of(row))), 0));
                }
            }
            // A row cut at its right edge hides output with no rows to count, so
            // the count alone would say the preview is whole. A call whose text
            // the client no longer holds (it fell out of the window) gets no
            // marker: a count promising a view that is gone is worse than none.
            //
            // The marker is one row in every state it is drawn in. The key label
            // is added only where the whole marker still fits on that one row,
            // because the label moves to a new call when the next output arrives
            // and the card it leaves is never measured again: a label that pushed
            // the marker onto a second row would shift a held view. The key keeps
            // working where the hint is dropped.
            let marker = if output.edit.is_some() {
                retained.kept.then(|| String::from("full output"))
            } else {
                match (output.hidden_rows(), retained.kept) {
                    (0, false) => None,
                    (0, true) => Some(String::from("cut")),
                    (hidden, _) => Some(format!("+{hidden} lines")),
                }
            };
            let marker = marker.map(|row| match retained.key {
                Some(key) => {
                    let labelled = format!("{row} · {key} expands");
                    if UnicodeWidthStr::width(labelled.as_str()) <= card.sides().inner(card.width) {
                        labelled
                    } else {
                        row
                    }
                }
                None => row,
            });
            if let Some(marker) = marker {
                rows.push(card.boxed(Line::from(Span::styled(marker, style.plain())), 0));
            }
        }
    }
    rows.push(foot);
    CallRows::Built(rows)
}

/// The styles a title row is drawn in.
struct TitleLook {
    /// The outcome's glyph, which leads the title.
    glyph: &'static str,
    /// The glyph's colour, which is also the colour of a running line's state.
    glyph_style: Style,
    /// The heading: the intent, the tool name, or a skill read's verb.
    name: Style,
    /// The tool name after an intent, and the argument summary.
    muted: Style,
    /// A skill's address.
    address: Style,
}

/// A call's title within `budget` columns, and the argument the title had no
/// room for.
///
/// The title is the glyph, then the skill read, the intent and the tool name,
/// or the name alone, and the argument after it when all of it fits. A
/// multi-line argument, a running shell command and, under `force_below`, any
/// argument comes back to be drawn under the title instead.
fn title_spans(
    meta: CardMeta<'_>,
    look: &TitleLook,
    budget: usize,
    running: bool,
    force_below: bool,
) -> (Vec<Span<'static>>, Option<(&'static str, String)>) {
    let mut title = Vec::with_capacity(6);
    title.push(Span::styled(look.glyph, look.glyph_style));
    title.push(Span::raw(" "));
    let mut used = look.glyph.width() + 1;
    let mut below = None;
    if let Some(address) = &meta.skill {
        // `✓ Read skill://name`, the verb in the title style and the address
        // in the warm colour a path gets.
        let verb = "Read";
        title.push(Span::styled(verb, look.name));
        used += verb.width();
        let address = truncate_cells(address, budget.saturating_sub(used + 1));
        title.push(Span::raw(" "));
        title.push(Span::styled(address, look.address));
    } else if let Some(intent) = &meta.intent {
        // The purpose leads the title, as a heading: it says what the call was
        // for, and the tool name after it says how.
        let heading = truncate_cells(intent, budget.saturating_sub(used));
        used += heading.width();
        title.push(Span::styled(heading, look.name));
        let name_width = meta.name.width();
        if used + 3 + name_width <= budget {
            title.push(Span::styled(" · ", look.muted));
            title.push(Span::styled(
                meta.name.into_owned(),
                look.muted.add_modifier(Modifier::BOLD),
            ));
            used += 3 + name_width;
        }
    } else {
        let shown_name = truncate_cells(&meta.name, budget.saturating_sub(used));
        used += shown_name.width();
        title.push(Span::styled(shown_name, look.name));
    }
    // The argument stays in the title only when all of it fits there: a cut
    // command reads as a different command, so one that does not fit is
    // drawn whole under the title instead.
    let room = budget.saturating_sub(used + 1);
    if meta.skill.is_none()
        && let Some((key, value)) = meta.primary
    {
        // A multi-line argument always goes below, so its one-line form is
        // never built, and so does a running shell command: it is drawn
        // highlighted under the title while the call is at work.
        let summary = (!force_below && !value.contains('\n') && !(running && key == COMMAND_KEY))
            .then(|| one_line(&value))
            .filter(|summary| summary.width() <= room);
        match summary {
            Some(summary) => {
                title.push(Span::raw(" "));
                title.push(Span::styled(summary, look.muted));
            }
            None => below = Some((key, value)),
        }
    }
    (title, below)
}

/// The rows of an argument the title had no room for.
///
/// A shell command is drawn under a `$ ` prompt with its later lines under the
/// first one's text, coloured by [`crate::shell_highlight`]; any other argument
/// is drawn as it is. Each line is cut to the preview's width and only the
/// first [`MAX_ARGUMENT_LINES`] are drawn, so a long script never pushes the
/// call's own result off the pane.
fn argument_rows(rows: &mut Vec<Indented>, card: &Card, key: &str, value: &str, theme: &Theme, muted: Style) {
    let text = Style::default().fg(theme.core.text);
    let command = key == COMMAND_KEY;
    let indent = if command { 2 } else { 0 };
    let mut lines = value.lines();
    let mut at_command = true;
    for (index, line) in lines.by_ref().take(MAX_ARGUMENT_LINES).enumerate() {
        let shown = truncate_cells(line.trim_end(), MAX_PREVIEW_CELLS);
        let mut spans = Vec::with_capacity(if command { 8 } else { 1 });
        if command {
            spans.push(Span::styled(if index == 0 { "$ " } else { "  " }, muted));
            let (words, next) = crate::shell_highlight::line(&shown, at_command, theme);
            at_command = next;
            spans.extend(words);
        } else {
            spans.push(Span::styled(shown, text));
        }
        rows.push(card.boxed(Line::from(spans), indent));
    }
    let hidden = lines.count();
    if hidden > 0 {
        let mut more = String::from("… +");
        push_u64(&mut more, u64::try_from(hidden).unwrap_or(u64::MAX));
        more.push_str(" lines");
        rows.push(card.boxed(Line::from(Span::styled(more, muted)), indent));
    }
}

/// When a call started, so a finished line can say how long it took.
///
/// Kept beside the pure functions because the duration wording lives here; the
/// reading itself belongs to the call that recorded it.
pub(crate) fn elapsed_since(started: Option<Instant>) -> Option<u64> {
    started.map(|start| u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX))
}

fn tool_state_label(state: &ToolState, lang: horon_agent_tool_types::Language) -> &'static str {
    use crate::i18n::{self, UiKey};
    let key = match state {
        ToolState::Running => UiKey::ToolStateRunning,
        ToolState::Done => UiKey::ToolStateDone,
        ToolState::Failed(_) => UiKey::ToolStateFailed,
        ToolState::Waiting(_) => UiKey::ToolStateNeedsApproval,
        ToolState::Settled(Decision::Allowed, _) => UiKey::ToolStateAllowed,
        ToolState::Settled(Decision::AllowedAlways, _) => UiKey::ToolStateAllowedAlways,
        ToolState::Settled(Decision::Denied, _) => UiKey::ToolStateDenied,
        ToolState::Settled(Decision::Unanswered, _) => UiKey::ToolStateNotAnswered,
    };
    i18n::ui(lang, key)
}
