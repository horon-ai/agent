//! What a tool call's card says, and how it is drawn.
//!
//! The parts that can be wrong without a terminal live here as plain functions:
//! the argument summary taken from streamed JSON (which is incomplete by
//! construction while the call is still arriving), the cut that keeps a
//! finished call's output small, the elapsed-time wording, and truncation that
//! respects cell width instead of byte or character count. The transcript tests
//! pin these directly, and [`card`] is the only place a card's shape is
//! decided: a rail in the colour of the call's phase, a header row, the
//! argument, the preview and its marker.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::keys::Key;
use crate::theme::changes::RowStyle;
use crate::theme::{Symbols, Theme};
use crate::transcript::ToolCall;
use crate::wrap::{self, Indented, Sides};

#[path = "tool_card.rs"]
mod card;

pub(crate) use card::rows_with;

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
    /// The key that shows the rest of this call's output, or folds it again
    /// while `text` is drawn.
    pub key: Option<Key>,
    /// The whole output, when the call is drawn expanded.
    pub text: Option<&'a str>,
    /// Whether the client still holds this call's text.
    pub kept: bool,
    /// Whether this is the call the expand key acts on.
    pub selected: bool,
    /// Whether the reader turned previews off (`transcript.tool_output_lines`
    /// is 0), in which case a finished call without a preview is not known to
    /// have printed nothing.
    pub previews_off: bool,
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
struct CardMeta {
    name: String,
    intent: Option<String>,
    skill: Option<String>,
    primary: Option<(&'static str, String)>,
    /// Whether the arguments are a whole JSON value, which is what tells a call
    /// still being written from one that only waits to run.
    complete: bool,
}

impl CardMeta {
    /// The meta of `call`, parsed once for as long as its name and arguments stay
    /// what they were: a card is drawn again for many reasons that leave both alone
    /// (a turning mark, a key that moved), and each of them would otherwise parse
    /// the arguments again.
    fn cached(call: &ToolCall) -> Arc<Self> {
        call.args_memo.meta(call, Self::of)
    }

    fn of(call: &ToolCall) -> Self {
        if call.input.trim().is_empty() {
            return Self {
                name: call.name.clone(),
                intent: None,
                skill: None,
                primary: None,
                complete: false,
            };
        }
        // A call still streaming is unfinished JSON, which the scan branch reads.
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&call.input) {
            let mut meta = Self::from_value(call.name.as_str(), value);
            meta.complete = true;
            return meta;
        }
        Self::from_partial(call.name.as_str(), &call.input)
    }

    fn from_value(call_name: &str, value: serde_json::Value) -> Self {
        let mut intent = string_field(&value, "intent");
        let mut name = call_name.to_string();
        let mut target = value;
        if call_name == TOOLBOX
            && let Some(inner) = string_field(&target, "tool")
        {
            name = inner;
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
        if matches!(name.as_str(), "manage_skill" | "skill_manage")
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
        if name.as_str() == "read"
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
            complete: false,
        }
    }

    fn from_partial(call_name: &str, input: &str) -> Self {
        let intent = scan_string(input, "intent")
            .map(|text| one_line(&text))
            .filter(|text| !text.is_empty());
        let mut name = call_name.to_string();
        if call_name == TOOLBOX
            && let Some(inner) = scan_string(input, "tool")
                .map(|text| one_line(&text))
                .filter(|text| !text.is_empty())
        {
            // Still streaming: the name arrives before the arguments.
            name = inner;
        }
        let mut skill = None;
        if matches!(name.as_str(), "manage_skill" | "skill_manage") {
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
        if name.as_str() == "read"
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
            complete: false,
        }
    }
}

/// What a call's arguments parsed to, kept with the name and text it was parsed
/// from.
///
/// A copy starts empty and parses for itself, and two calls are the same call
/// whatever either has kept. The kept meta is used only while the call's name and
/// arguments are what they were when it was parsed, so an edit to either (by any
/// path) is read again rather than trusted.
#[derive(Default)]
pub struct ArgsMemo(Mutex<Option<Memoed>>);

struct Memoed {
    name: String,
    input: String,
    meta: Arc<CardMeta>,
}

impl ArgsMemo {
    fn meta(&self, call: &ToolCall, parse: impl FnOnce(&ToolCall) -> CardMeta) -> Arc<CardMeta> {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(memoed) = kept.as_ref()
            && memoed.name == call.name
            && memoed.input == call.input
        {
            return Arc::clone(&memoed.meta);
        }
        let meta = Arc::new(parse(call));
        *kept = Some(Memoed {
            name: call.name.clone(),
            input: call.input.clone(),
            meta: Arc::clone(&meta),
        });
        meta
    }
}

impl Clone for ArgsMemo {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for ArgsMemo {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for ArgsMemo {}

impl std::fmt::Debug for ArgsMemo {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ArgsMemo")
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
pub(crate) fn one_line(value: &str) -> String {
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
            let clean = crate::look::strip_ansi_escapes(row);
            rows.push(truncate_cells(&clean, MAX_PREVIEW_CELLS));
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

/// A catalog string whose `{n}` is `count`, such as `+3 lines`.
pub(crate) fn counted(language: horon_agent_tool_types::Language, key: crate::i18n::ScreenKey, count: usize) -> String {
    crate::i18n::screen(language, key).replace("{n}", &count.to_string())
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
        CallRows::Expanded(expanded) => {
            let Expanded {
                mut head,
                text,
                style,
                sides,
                foot,
            } = *expanded;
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
    /// Every line is built: the header, the argument, a failure, the preview
    /// and its marker.
    Built(Vec<Indented>),
    /// The lines above the output, the output itself, and the row under it.
    ///
    /// Boxed: it is the rare variant and several times the size of the other.
    Expanded(Box<Expanded<'a>>),
}

/// The parts of an expanded call (see [`CallRows::Expanded`]).
pub(crate) struct Expanded<'a> {
    /// The lines above the output: the header, the argument, a failure's
    /// message and the `Output` divider.
    pub(crate) head: Vec<Indented>,
    /// The whole kept output, one row per line.
    pub(crate) text: &'a str,
    /// The style every output row is drawn in, or the styles that tell an
    /// added line and a removed one apart.
    pub(crate) style: RowStyle,
    /// The card's rail, widened so an output row starts under the header's
    /// title like every other body row of the card.
    pub(crate) sides: Sides,
    /// The row under the output: the key that folds the call again, or a
    /// blank row of the card when no key is bound.
    pub(crate) foot: Indented,
}

/// When a call started, so a finished line can say how long it took.
///
/// Kept beside the pure functions because the duration wording lives here; the
/// reading itself belongs to the call that recorded it.
pub(crate) fn elapsed_since(started: Option<Instant>) -> Option<u64> {
    started.map(|start| u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX))
}
