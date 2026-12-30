//! The status line, assembled from named segments.
//!
//! The line the client draws at the bottom is a list of segments: the model,
//! the session, the turn's state, the working directory, token counts, the
//! context percentage, the time and a pending-decision marker. A preset names
//! the segments for each side, and `statusline.preset = "custom"` replaces that
//! with the explicit `statusline.left` and `statusline.right` arrays.
//!
//! Two segments are opt-in and no preset draws them: `usage`, the tokens the
//! whole session has spent, and `cost`, the daemon's own estimate when it
//! publishes one. Both read values the runtime reports, so a metric nobody
//! measured draws nothing at all rather than a zero.
//!
//! Two rules keep a narrow terminal readable: a segment with no data draws
//! nothing at all, and when the line does not fit the least important segment
//! is dropped first. A misspelled segment is reported once and skipped instead
//! of hiding the rest of the line.
//!
//! Two appearance settings sit on top of the theme and the glyph preset:
//! `statusline.separator` names the mark between the parts, or `preset` keeps
//! the glyph preset's own, and `statusline.background` either takes the theme's
//! `status_bg` or leaves the terminal's own background unpainted. Neither needs
//! a theme file edit, and [`apply_appearance`] applies both on every settings
//! snapshot the client resolves.

use std::borrow::Cow;

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use time::{OffsetDateTime, Time};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::settings::Settings;
use crate::theme::{Symbols, Theme};

mod branch;
mod throughput;
pub(crate) use branch::git_branch;
pub use throughput::Throughput;

/// The segments a status line can show, in catalogue order.
pub const SEGMENT_IDS: &[&str] = &[
    "model",
    "session",
    "status",
    "path",
    "tokens",
    "context_pct",
    "usage",
    "cost",
    "time",
    "pending",
    "elapsed",
    "branch",
    "resources",
];

/// One segment of the status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentId {
    /// `provider/model`.
    Model,
    /// The session id, shortened.
    Session,
    /// What the turn is doing.
    Status,
    /// The working directory.
    Path,
    /// Input and output tokens of the last request.
    Tokens,
    /// Share of the context window used.
    ContextPct,
    /// Tokens the whole session has spent, when the runtime reports them.
    Usage,
    /// The daemon's own spend estimate, when it publishes one.
    Cost,
    /// Local wall-clock time.
    Time,
    /// A parked approval or question.
    Pending,
    /// How long the running turn has taken, or the last one took.
    Elapsed,
    /// The git branch of the working directory.
    Branch,
    /// CPU and memory share of the machine per tool process of the session.
    Resources,
}

impl SegmentId {
    /// The segment a settings value names, or `None` for an unknown id.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "model" => Some(Self::Model),
            "session" => Some(Self::Session),
            "status" => Some(Self::Status),
            "path" => Some(Self::Path),
            "tokens" => Some(Self::Tokens),
            "context_pct" => Some(Self::ContextPct),
            "usage" => Some(Self::Usage),
            "cost" => Some(Self::Cost),
            "time" => Some(Self::Time),
            "pending" => Some(Self::Pending),
            "elapsed" => Some(Self::Elapsed),
            "branch" => Some(Self::Branch),
            "resources" => Some(Self::Resources),
            _ => None,
        }
    }

    /// The id a settings file uses.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Session => "session",
            Self::Status => "status",
            Self::Path => "path",
            Self::Tokens => "tokens",
            Self::ContextPct => "context_pct",
            Self::Usage => "usage",
            Self::Cost => "cost",
            Self::Time => "time",
            Self::Pending => "pending",
            Self::Elapsed => "elapsed",
            Self::Branch => "branch",
            Self::Resources => "resources",
        }
    }

    /// How hard this segment is to lose. The lowest priority is dropped first
    /// when the line does not fit.
    pub fn priority(self) -> u8 {
        match self {
            Self::Time => 2,
            Self::Session => 3,
            Self::Tokens => 4,
            Self::Elapsed => 6,
            Self::Branch => 5,
            Self::Resources => 3,
            Self::Cost => 4,
            Self::ContextPct => 6,
            Self::Usage => 5,
            Self::Path => 6,
            Self::Pending => 7,
            Self::Status => 8,
            Self::Model => 9,
        }
    }
}

/// The token counts one request reported.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenTotals {
    /// Prompt tokens.
    pub input: u64,
    /// Completion tokens.
    pub output: u64,
    /// Prompt tokens served from the provider's cache.
    pub cache_read: u64,
    /// Prompt tokens written to the provider's cache.
    pub cache_creation: u64,
}

impl TokenTotals {
    /// Tokens the request occupied in the context window.
    pub fn used(self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_creation)
    }
}

/// Token totals the runtime reported for the whole session so far.
///
/// Every field is optional for the same reason the report's are: a provider
/// that recorded no cache accounting recorded nothing, and a screen that drew
/// `0` there would state a measurement nobody made. A total the runtime does
/// not report stays `None` and the segment leaves it out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageTotals {
    /// Summed prompt tokens.
    pub input: Option<u64>,
    /// Summed completion tokens.
    pub output: Option<u64>,
    /// Summed cache-read prompt tokens.
    pub cache_read: Option<u64>,
    /// Summed cache-write prompt tokens.
    pub cache_creation: Option<u64>,
}

impl UsageTotals {
    /// Whether the runtime reported any total at all.
    pub fn is_known(self) -> bool {
        self.input.is_some() || self.output.is_some() || self.cache_read.is_some() || self.cache_creation.is_some()
    }

    /// These totals plus one more provider call.
    ///
    /// The client keeps this running between reports so the segment moves with
    /// each answer instead of waiting for the next requested report: a status
    /// line that lags a whole turn is the one thing a cumulative figure is for.
    /// A cache count stays unknown until a call reports one, which is what
    /// tells a provider that omits cache accounting from one that billed zero.
    #[must_use]
    pub fn plus(self, input: u64, output: u64, cache_read: Option<u64>, cache_creation: Option<u64>) -> Self {
        let add = |total: Option<u64>, delta: Option<u64>| match (total, delta) {
            (Some(total), Some(delta)) => Some(total.saturating_add(delta)),
            (Some(total), None) | (None, Some(total)) => Some(total),
            (None, None) => None,
        };
        Self {
            input: Some(self.input.unwrap_or(0).saturating_add(input)),
            output: Some(self.output.unwrap_or(0).saturating_add(output)),
            cache_read: add(self.cache_read, cache_read),
            cache_creation: add(self.cache_creation, cache_creation),
        }
    }
}

/// What the runtime reported about a session's spending.
///
/// Taken once when the session is read and again when the model moves, rather
/// than per frame: the status line renders tens of times a second and each of
/// those reads is a request over the socket.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct UsageSnapshot {
    /// Cumulative token totals, `None` when the runtime reported none.
    pub totals: Option<UsageTotals>,
    /// Context window of the route in force. `None` means unknown, never the
    /// default window of some other model.
    pub context_window: Option<u64>,
    /// The daemon's own spend estimate. `None` when it publishes none, which
    /// is every report from a build without a price table.
    pub cost: Option<f64>,
}

/// What the segments read, taken as a snapshot so the renderer stays a plain
/// function.
#[derive(Debug, Clone, Copy, Default)]
pub struct StatusData<'a> {
    /// Provider reported by the daemon.
    pub provider: Option<&'a str>,
    /// Model reported by the daemon.
    pub model: Option<&'a str>,
    /// Reasoning effort the daemon reported for the model, e.g. `high`.
    pub effort: Option<&'a str>,
    /// Session the client is attached to.
    pub session_id: Option<&'a str>,
    /// Whether a turn is in flight.
    pub pending_turn: bool,
    /// Whether the client lost its harness connection.
    pub disconnected: bool,
    /// Latest session status word, e.g. `idle` or `generating`.
    pub session_status: Option<&'a str>,
    /// A parked approval or question, already worded for the line.
    pub prompt: Option<&'a str>,
    /// Working directory of the client.
    pub cwd: Option<&'a str>,
    /// The user's home directory, shortened to `~` in the path segment.
    pub home: Option<&'a str>,
    /// Latest token totals.
    pub tokens: Option<TokenTotals>,
    /// Average output tokens per second over the session, once measured.
    pub tps: Option<u64>,
    /// Context window the runtime reported for the route in force, used by
    /// `context_pct` when `statusline.context_window` is unset.
    pub capacity: Option<u64>,
    /// Cumulative token totals of the session, when the runtime reported them.
    pub usage: Option<UsageTotals>,
    /// The daemon's own spend estimate, when it publishes one.
    pub cost: Option<f64>,
    /// The spinner glyph for the frame being drawn.
    ///
    /// Supplied only while a turn is in flight and only by a motion preset that
    /// animates: `reduced` always hands the same first frame and `static` hands
    /// none, which is how those presets suppress the animation without the
    /// status segment knowing about them. Every frame is a `&'static str`, so a
    /// caller cannot hand over text that outlives its own draw.
    pub spinner: Option<&'static str>,
    /// Local time, from the clock.
    pub now: Option<Time>,
    /// Milliseconds the running turn has taken, or the last turn took.
    pub elapsed_ms: Option<u64>,
    /// The git branch of the working directory, when it is in a repository.
    pub branch: Option<&'a str>,
    /// Each running tool's share of the machine, already drawn as the segment
    /// shows it; `None` while no tool process runs.
    pub resources: Option<&'a str>,
    /// Active UI language for status words (`idle`, `running`, `disconnected`).
    pub language: horon_agent_tool_types::Language,
}

/// A named arrangement of segments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    /// The full line: state, model and directory on the left, counts and the
    /// clock on the right.
    Default,
    /// The model on the left, the state on the right.
    Minimal,
    /// Whatever `statusline.left` and `statusline.right` name.
    Custom,
}

impl Preset {
    /// The preset a settings value names.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "default" => Some(Self::Default),
            "minimal" => Some(Self::Minimal),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    /// The name the settings registry uses.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Minimal => "minimal",
            Self::Custom => "custom",
        }
    }

    /// The segments this preset puts on each side.
    pub fn segments(self) -> (Vec<SegmentId>, Vec<SegmentId>) {
        match self {
            Self::Default => (
                vec![
                    SegmentId::Status,
                    SegmentId::Elapsed,
                    SegmentId::Model,
                    SegmentId::Path,
                    SegmentId::Branch,
                ],
                vec![SegmentId::Resources, SegmentId::Tokens, SegmentId::ContextPct],
            ),
            Self::Minimal => (vec![SegmentId::Model], vec![SegmentId::Status]),
            Self::Custom => (Vec::new(), Vec::new()),
        }
    }
}

/// Apply status-line overrides to the active theme and glyph preset.
pub(crate) fn apply_appearance(settings: &Settings, theme: &mut Theme, symbols: &mut Symbols) {
    match settings.text("statusline.separator") {
        Some("dot") => symbols.separator = DEFAULT_SEPARATOR,
        Some("bar") => symbols.separator = "|",
        _ => {}
    }
    if settings.text("statusline.background") == Some("terminal") {
        theme.status.status_bg = Color::Reset;
    }
}

/// How long the path segment may get before it is shortened from the left.
pub const PATH_MAX_DEFAULT: i64 = 40;

/// The resolved status-line layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// The preset that produced the segments.
    pub preset: Preset,
    /// Segments drawn from the left, in order.
    pub left: Vec<SegmentId>,
    /// Segments drawn from the right, in order.
    pub right: Vec<SegmentId>,
    /// Longest path the `path` segment shows; `0` keeps it whole.
    pub path_max: usize,
    /// Manual override of the context window `context_pct` divides by.
    ///
    /// `0` means "no override": the window the runtime reported is used. A
    /// value above zero outranks the report, which is what a user who knows
    /// their route better than the daemon does wants.
    pub context_window: u64,
}

impl Default for Layout {
    fn default() -> Self {
        let preset = Preset::Default;
        let (left, right) = preset.segments();
        Self {
            preset,
            left,
            right,
            path_max: usize::try_from(PATH_MAX_DEFAULT).unwrap_or(40),
            context_window: 0,
        }
    }
}

impl Layout {
    /// Whether either side draws `id`.
    pub fn shows(&self, id: SegmentId) -> bool {
        self.left.contains(&id) || self.right.contains(&id)
    }

    /// Build the layout from the settings in force.
    ///
    /// The returned sentences name unknown segment ids; they are warnings for
    /// the transcript, and the segment is skipped so the rest still draws.
    pub fn from_settings(settings: &Settings) -> (Self, Vec<String>) {
        let preset = match settings.text("statusline.preset") {
            Some(value) => Preset::parse(value).unwrap_or(Preset::Default),
            None => Preset::Default,
        };
        let mut warnings = Vec::new();
        let (left, right) = match preset {
            Preset::Custom => (
                named_segments(settings, "statusline.left", &mut warnings),
                named_segments(settings, "statusline.right", &mut warnings),
            ),
            named => named.segments(),
        };
        let path_max = match settings.number("statusline.path_max") {
            Some(value) if value >= 0 => usize::try_from(value).unwrap_or(0),
            Some(_) | None => usize::try_from(PATH_MAX_DEFAULT).unwrap_or(40),
        };
        let context_window = match settings.number("statusline.context_window") {
            Some(value) if value > 0 => u64::try_from(value).unwrap_or(0),
            Some(_) | None => 0,
        };
        (
            Self {
                preset,
                left,
                right,
                path_max,
                context_window,
            },
            warnings,
        )
    }

    /// The context window the segments divide by.
    ///
    /// The setting is an override and wins whenever it is set; otherwise the
    /// capacity the runtime reported for the route in force is used, so a model
    /// switch refreshes the denominator without a restart. `0` means neither is
    /// known, and the segment draws nothing.
    pub fn capacity(&self, data: &StatusData<'_>) -> u64 {
        if self.context_window > 0 {
            self.context_window
        } else {
            data.capacity.unwrap_or(0)
        }
    }
}

/// Parse one segment array, warning about ids the catalogue does not have.
fn named_segments(settings: &Settings, key: &str, warnings: &mut Vec<String>) -> Vec<SegmentId> {
    let values = match settings.list(key) {
        Some(values) => values,
        None => return Vec::new(),
    };
    let mut segments = Vec::new();
    for value in values {
        match SegmentId::parse(value) {
            Some(id) => {
                if !segments.contains(&id) {
                    segments.push(id);
                }
            }
            None => warnings.push(format!("unknown segment \"{value}\" in {key}; skipped")),
        }
    }
    segments
}

/// The local wall-clock time, read once per frame by the renderer.
pub fn local_now() -> Time {
    let now = OffsetDateTime::now_utc();
    let tz = horon_agent_tool_types::active_timezone();
    now.to_offset(tz.offset_at(now)).time()
}

/// The clock the status line shows, to the minute.
///
/// The minutes are what the line prints, and they are the one thing on screen
/// that moves with no input at all: the idle loop reads them to know when a
/// frame is due.
pub fn local_minute() -> (u32, u32) {
    let now = local_now();
    (u32::from(now.hour()), u32::from(now.minute()))
}

/// How long until the local minute shown by [`SegmentId::Time`] rolls over.
pub fn until_next_minute() -> std::time::Duration {
    let now = local_now();
    let secs = u64::from(59u8.saturating_sub(now.second()));
    let nanos = 1_000_000_000u32.saturating_sub(now.nanosecond());
    std::time::Duration::new(secs, nanos).max(std::time::Duration::from_millis(1))
}

/// One visible segment: its id, its text, its display width and its colour.
#[derive(Debug, Clone)]
struct Entry {
    id: SegmentId,
    text: Cow<'static, str>,
    width: usize,
    /// Byte length of `text` before the part that gives way first under width
    /// pressure (the model's effort suffix), so dropping it truncates in place.
    effort_trim_len: Option<usize>,
    style: Style,
}

/// Display width of a status-line segment, avoiding Unicode scanning on ASCII.
fn text_width(text: &str) -> usize {
    if text.bytes().all(|byte| (0x20..=0x7e).contains(&byte)) {
        text.len()
    } else {
        UnicodeWidthStr::width(text)
    }
}

/// Draw the status line into `width` columns.
///
/// The left segments are followed by a right-aligned group. When the two do
/// not fit, segments are dropped in ascending priority order until they do; a
/// zero-width area draws nothing.
pub fn render(data: &StatusData<'_>, layout: &Layout, theme: &Theme, symbols: Symbols, width: u16) -> Line<'static> {
    if width == 0 {
        return Line::default();
    }
    let mut left = collect(&layout.left, data, layout, theme, symbols);
    let mut right = collect(&layout.right, data, layout, theme, symbols);
    let available = usize::from(width);
    let sep_style = Style::default().fg(theme.core.border);
    let separator = match symbols.separator {
        "·" => Span::styled(" · ", sep_style),
        "|" => Span::styled(" | ", sep_style),
        "\u{e0b1}" => Span::styled(" \u{e0b1} ", sep_style),
        other => Span::styled(format!(" {other} "), sep_style),
    };
    let sep_width = text_width(&separator.content);
    let (left_width, right_width) = loop {
        let left_width = side_width(&left, sep_width);
        let right_width = side_width(&right, sep_width);
        let used = left_width
            .saturating_add(right_width)
            .saturating_add(gap_width(&left, &right));
        if used <= available {
            break (left_width, right_width);
        }
        // The last segment stays even when it is wider than the pane: a
        // clipped model is more useful than an empty bar. What it gives up
        // first is the effort, so a clip lands inside the model name rather
        // than cutting the line at a dangling separator.
        if left.len() + right.len() <= 1 {
            if drop_effort(&mut left, &mut right) {
                continue;
            }
            break (left_width, right_width);
        }
        if !drop_lowest(&mut left, &mut right) {
            break (left_width, right_width);
        }
    };
    let has_both = !left.is_empty() && !right.is_empty();
    let gap = available.saturating_sub(left_width).saturating_sub(right_width);
    let span_count = left
        .len()
        .saturating_mul(2)
        .saturating_add(right.len().saturating_mul(2))
        .saturating_add(usize::from(has_both && gap > 0));
    let mut spans = Vec::with_capacity(span_count);
    push_side(&mut spans, left, &separator);
    if gap > 0 && has_both {
        spans.push(crate::wrap::padding(gap));
    }
    push_side(&mut spans, right, &separator);
    Line::from(spans)
}

/// The visible segments of one side, in order, without empty entries.
fn collect(ids: &[SegmentId], data: &StatusData<'_>, layout: &Layout, theme: &Theme, symbols: Symbols) -> Vec<Entry> {
    let mut entries = Vec::with_capacity(ids.len());
    for &id in ids {
        let (text, effort_trim_len) = segment_entry_text(id, data, layout, symbols);
        if text.is_empty() {
            continue;
        }
        let width = text_width(&text);
        entries.push(Entry {
            id,
            text,
            width,
            effort_trim_len,
            style: segment_style(id, data, theme),
        });
    }
    entries
}

/// The text of one segment (or empty when it has no data), plus the byte offset
/// where a droppable effort suffix starts.
fn segment_entry_text(
    id: SegmentId,
    data: &StatusData<'_>,
    layout: &Layout,
    symbols: Symbols,
) -> (Cow<'static, str>, Option<usize>) {
    if id == SegmentId::Status && data.spinner.is_none() {
        let word = localized_status_word(status_word(data), data.language);
        return (word, None);
    }
    let text = match id {
        SegmentId::Model => {
            // The model's own name, without the provider or the route it was
            // reached through: `magpie/group/deepseek-v4.1-flash` reads as
            // `deepseek-v4.1-flash`.
            let name = match (data.provider, data.model) {
                (_, Some(model)) => model.rsplit('/').next().unwrap_or(model),
                (Some(provider), None) => provider,
                (None, None) => "",
            };
            if name.is_empty() {
                return (Cow::Borrowed(""), None);
            }
            // The model's effort is what a narrow line gives up first: the
            // model name alone still says which model answers, while the effort
            // says how hard it thinks.
            if let Some(effort) = effort_text(data) {
                let separator = segment_separator(symbols);
                let mut text = String::with_capacity(name.len() + separator.len() + effort.len() + 2);
                text.push_str(name);
                let trim_len = text.len();
                text.push(' ');
                text.push_str(separator);
                text.push(' ');
                text.push_str(effort);
                return (Cow::Owned(text), Some(trim_len));
            }
            return (Cow::Owned(name.to_string()), None);
        }
        SegmentId::Session => match data.session_id {
            Some(id) => short_id(id),
            None => String::new(),
        },
        SegmentId::Status => match data.spinner {
            Some(glyph) => {
                let word = localized_status_word(status_word(data), data.language);
                let mut text = String::with_capacity(word.len() + 1 + glyph.len());
                text.push_str(&word);
                text.push(' ');
                text.push_str(glyph);
                text
            }
            None => unreachable!("handled above"),
        },
        SegmentId::Path => match data.cwd {
            Some(cwd) => shorten_path(cwd, data.home, layout.path_max, symbols.ellipsis),
            None => String::new(),
        },
        SegmentId::Tokens => match data.tokens {
            Some(tokens) => {
                let mut text = String::with_capacity(if data.tps.is_some() { 32 } else { 20 });
                text.push_str(symbols.tokens_in);
                push_compact(&mut text, tokens.input);
                text.push(' ');
                text.push_str(symbols.tokens_out);
                push_compact(&mut text, tokens.output);
                if let Some(tps) = data.tps {
                    text.push(' ');
                    crate::tool_line::push_u64(&mut text, tps);
                    text.push_str(" tok/s");
                }
                text
            }
            None => String::new(),
        },
        SegmentId::ContextPct => context_text(data, layout.capacity(data)),
        SegmentId::Usage => usage_text(data.usage, symbols),
        SegmentId::Cost => cost_text(data.cost),
        SegmentId::Time => match data.now {
            Some(now) => format!("{:02}:{:02}", now.hour(), now.minute()),
            None => String::new(),
        },
        SegmentId::Pending => match data.prompt {
            Some(prompt) => prompt.to_string(),
            None => String::new(),
        },
        SegmentId::Elapsed => match data.elapsed_ms {
            Some(millis) => {
                let mut text = String::with_capacity(12);
                crate::tool_line::push_elapsed(&mut text, millis);
                text
            }
            None => String::new(),
        },
        SegmentId::Branch => match data.branch {
            Some(branch) => {
                let mut text = String::with_capacity(symbols.branch.len() + branch.len());
                text.push_str(symbols.branch);
                text.push_str(branch);
                text
            }
            None => String::new(),
        },
        SegmentId::Resources => data.resources.map_or_else(String::new, |text| {
            crate::look::adapt_chrome(text, &symbols).into_owned()
        }),
    };
    (Cow::Owned(text), None)
}

/// The reasoning effort, when the daemon reported one worth drawing.
///
/// A blank effort is no effort: drawn as it is, it leaves a separator with
/// nothing after it.
fn effort_text<'a>(data: &StatusData<'a>) -> Option<&'a str> {
    data.effort.filter(|effort| !effort.trim().is_empty())
}

/// The separator the model and its effort are joined with, as the preset draws
/// it.
fn segment_separator(symbols: Symbols) -> &'static str {
    if symbols.separator.is_empty() {
        DEFAULT_SEPARATOR
    } else {
        symbols.separator
    }
}

/// The separator used when a preset draws none of its own.
const DEFAULT_SEPARATOR: &str = "·";

fn localized_status_word(word: &str, lang: horon_agent_tool_types::Language) -> Cow<'static, str> {
    use crate::i18n::{self, UiKey};
    match word {
        "disconnected" => Cow::Borrowed(i18n::ui(lang, UiKey::StatusDisconnected)),
        "requires_action" => Cow::Borrowed(i18n::ui(lang, UiKey::StatusRequiresAction)),
        "connecting" => Cow::Borrowed(i18n::ui(lang, UiKey::StatusConnecting)),
        "attached" => Cow::Borrowed(i18n::ui(lang, UiKey::StatusAttached)),
        "cancelled" => Cow::Borrowed(i18n::ui(lang, UiKey::StatusCancelled)),
        "running" => Cow::Borrowed(i18n::ui(lang, UiKey::StatusRunning)),
        "idle" => Cow::Borrowed(i18n::ui(lang, UiKey::StatusIdle)),
        other => Cow::Owned(other.to_owned()),
    }
}

/// What the turn is doing, in the vocabulary the status segment uses.
fn status_word<'a>(data: &StatusData<'a>) -> &'a str {
    // A lost connection outranks the turn: whatever the turn was doing, it is
    // not doing it any more, and nothing the user types will reach the harness.
    if data.disconnected {
        return "disconnected";
    }
    if data.prompt.is_some() {
        return "requires_action";
    }
    if data.pending_turn {
        return "running";
    }
    match data.session_status {
        Some("generating") => "running",
        Some(status) if !status.is_empty() => status,
        Some(_) | None => "idle",
    }
}

/// The colour of one segment.
fn segment_style(id: SegmentId, data: &StatusData<'_>, theme: &Theme) -> Style {
    match id {
        SegmentId::Model => Style::default().fg(theme.status.status_accent),
        SegmentId::Status | SegmentId::Pending => {
            if data.disconnected {
                Style::default().fg(theme.core.error)
            } else if data.prompt.is_some() || data.pending_turn {
                Style::default().fg(theme.core.warning)
            } else {
                Style::default().fg(theme.core.success)
            }
        }
        SegmentId::Usage | SegmentId::Cost | SegmentId::Resources => Style::default().fg(theme.status.status_accent),
        SegmentId::Branch => Style::default().fg(theme.core.warning),
        SegmentId::Session
        | SegmentId::Path
        | SegmentId::Tokens
        | SegmentId::ContextPct
        | SegmentId::Time
        | SegmentId::Elapsed => Style::default().fg(theme.status.status_text),
    }
}

/// A session id shortened to its leading characters.
fn short_id(id: &str) -> String {
    const SHORT: usize = 8;
    let count = id.chars().count();
    if count <= SHORT {
        return id.to_string();
    }
    id.chars().take(SHORT).collect()
}

/// A path with the home directory replaced by `~` and a width limit applied
/// from the left, so the leaf stays visible.
///
/// The cut lands on a segment boundary: what follows the ellipsis is a whole
/// directory name rather than the tail of one, which is the difference between
/// a path that can be read and a string of letters. A single name longer than
/// the room left is cut inside itself, on a character boundary, with the
/// ellipsis kept; `max = 0` keeps the path whole. The width is counted in cells,
/// so a name of wide characters costs what it draws.
fn shorten_path(path: &str, home: Option<&str>, max: usize, ellipsis: &str) -> String {
    let text = match home {
        Some(home) if !home.is_empty() => {
            if path == home {
                "~".to_string()
            } else {
                match path.strip_prefix(home) {
                    Some(rest) if rest.starts_with('/') || rest.starts_with('\\') => {
                        let mut out = String::with_capacity(1 + rest.len());
                        out.push('~');
                        out.push_str(rest);
                        out
                    }
                    Some(_) | None => path.to_string(),
                }
            }
        }
        Some(_) | None => path.to_string(),
    };
    if max == 0 || text.width() <= max {
        return text;
    }
    // A separator in the path is what makes `…/` (or `.../`) honest: the marker
    // then stands for the directories left out. A lone name is marked with the
    // ellipsis alone, because there is no boundary it could have been cut at,
    // and so is a path with no room for the extra slash cell.
    let ellipsis_width = ellipsis.width();
    if max < ellipsis_width {
        return tail_cells(&text, max);
    }
    let marked = text.contains(['/', '\\']) && max > ellipsis_width + 1;
    let marker = if marked {
        format!("{ellipsis}/")
    } else {
        ellipsis.to_string()
    };
    let budget = max.saturating_sub(marker.width());
    let segments: Vec<&str> = text.split(['/', '\\']).filter(|segment| !segment.is_empty()).collect();
    let mut kept: Vec<&str> = Vec::new();
    let mut used = 0;
    for segment in segments.iter().rev() {
        let cells = segment.width();
        let cost = if kept.is_empty() { cells } else { cells + 1 };
        if used + cost > budget {
            break;
        }
        used += cost;
        kept.push(segment);
    }
    if kept.is_empty() {
        // Not even the last name fits whole: its tail is worth more than its
        // head, since the leaf is what says where the client is working.
        let last = segments.last().copied().unwrap_or("");
        return format!("{marker}{}", tail_cells(last, budget));
    }
    kept.reverse();
    format!("{marker}{}", kept.join("/"))
}

/// The last `budget` cells of `text`, starting at a character boundary.
fn tail_cells(text: &str, budget: usize) -> String {
    let mut used = 0;
    let mut start = text.len();
    for (index, cluster) in text.grapheme_indices(true).rev() {
        let cells = UnicodeWidthStr::width(cluster);
        if used + cells > budget {
            break;
        }
        used += cells;
        start = index;
    }
    text[start..].to_string()
}

/// A token count in a compact form, e.g. `12.3k`.
pub(crate) fn compact(value: u64) -> String {
    if value >= 1_000_000 {
        format!("{:.1}m", value as f64 / 1_000_000.0)
    } else if value >= 1_000 {
        format!("{:.1}k", value as f64 / 1_000.0)
    } else {
        value.to_string()
    }
}

/// The tokens the session has spent so far, or nothing when the runtime
/// reported no total.
///
/// Only a metric that was recorded is drawn: a provider that omitted cache
/// accounting prints `Σ↑in ↓out`, never a zero for it. The `Σ` is what tells a
/// cumulative figure from the last request's `↑in ↓out`, which the `tokens`
/// segment draws.
fn usage_text(usage: Option<UsageTotals>, symbols: Symbols) -> String {
    let Some(usage) = usage else {
        return String::new();
    };
    // Cache tokens only when one of the two was reported and the sum is not
    // zero: a provider that omitted both measured nothing, and one that
    // reported zero has nothing worth a column.
    let cache = match (usage.cache_read, usage.cache_creation) {
        (None, None) => 0,
        (read, creation) => read.unwrap_or(0).saturating_add(creation.unwrap_or(0)),
    };
    let parts = usize::from(usage.input.is_some()) + usize::from(usage.output.is_some()) + usize::from(cache > 0);
    if parts == 0 {
        return String::new();
    }
    // One buffer, written straight through: the segment is redrawn with every
    // frame, and writing compact counts directly avoids per-part allocations
    // and a reallocation on the three-part UTF-8 case.
    let mut text = String::with_capacity(2 + parts * 10);
    text.push_str(symbols.tokens_total);
    if let Some(input) = usage.input {
        text.push_str(symbols.tokens_in);
        push_compact(&mut text, input);
    }
    if let Some(output) = usage.output {
        if usage.input.is_some() {
            text.push(' ');
        }
        text.push_str(symbols.tokens_out);
        push_compact(&mut text, output);
    }
    if cache > 0 {
        if usage.input.is_some() || usage.output.is_some() {
            text.push(' ');
        }
        text.push_str(symbols.tokens_cache);
        push_compact(&mut text, cache);
    }
    text
}

/// Append [`compact`]'s representation directly into `out`.
pub(crate) fn push_compact(out: &mut String, value: u64) {
    if value < 1_000 {
        crate::tool_line::push_u64(out, value);
        return;
    }
    use std::fmt::Write as _;
    let result = if value >= 1_000_000 {
        write!(out, "{:.1}m", value as f64 / 1_000_000.0)
    } else {
        write!(out, "{:.1}k", value as f64 / 1_000.0)
    };
    if result.is_err() {
        // `fmt::Write` for `String` is infallible.
    }
}

/// The daemon's spend estimate, or nothing when it publishes none.
///
/// This build carries no price table, so the field is absent on every report;
/// drawing `$0.00` for it would claim a price nobody computed.
fn cost_text(cost: Option<f64>) -> String {
    match cost {
        Some(cost) if cost.is_finite() && cost >= 0.0 => format!("${cost:.2}"),
        Some(_) | None => String::new(),
    }
}

/// The context percentage, or nothing when the window size or the totals are
/// unknown.
fn context_text(data: &StatusData<'_>, window: u64) -> String {
    if window == 0 {
        return String::new();
    }
    let Some(tokens) = data.tokens else {
        return String::new();
    };
    let percent = (tokens.used().saturating_mul(100) / window).min(100);
    // The window rides beside the share, as `4%|1M`, so the reader knows what
    // the percentage is of without a separate segment.
    let mut text = String::with_capacity(12);
    crate::tool_line::push_u64(&mut text, percent);
    text.push_str("%|");
    push_window_label(&mut text, window);
    text
}

/// Append a context window as a short count (`1M`, `200K`, `1.5M`, `128K`) into `out`.
fn push_window_label(out: &mut String, window: u64) {
    let (unit, suffix) = if window >= 1_000_000 {
        (1_000_000, 'M')
    } else if window >= 1_000 {
        (1_000, 'K')
    } else {
        crate::tool_line::push_u64(out, window);
        return;
    };
    if window.is_multiple_of(unit) {
        crate::tool_line::push_u64(out, window / unit);
        out.push(suffix);
    } else {
        // One decimal, dropped when it is zero: a 1 048 576-token window
        // reads `1M`, the way the provider advertises it.
        let tenths = window.saturating_mul(10) / unit;
        crate::tool_line::push_u64(out, tenths / 10);
        if !tenths.is_multiple_of(10) {
            out.push('.');
            out.push((b'0' + (tenths % 10) as u8) as char);
        }
        out.push(suffix);
    }
}

/// Width of one side's spans, separators included.
fn side_width(entries: &[Entry], sep_width: usize) -> usize {
    let content: usize = entries.iter().map(|entry| entry.width).sum();
    let seps = entries.len().saturating_sub(1).saturating_mul(sep_width);
    content.saturating_add(seps)
}

/// One space between the two sides, when both have something to draw.
fn gap_width(left: &[Entry], right: &[Entry]) -> usize {
    usize::from(!left.is_empty() && !right.is_empty())
}

/// Append one side's text with separators between entries but not around it.
fn push_side(spans: &mut Vec<Span<'static>>, entries: Vec<Entry>, separator: &Span<'static>) {
    for (index, entry) in entries.into_iter().enumerate() {
        if index > 0 {
            spans.push(separator.clone());
        }
        spans.push(Span::styled(entry.text, entry.style));
    }
}

/// Remove the lowest-priority visible segment. Returns whether one was removed.
fn drop_lowest(left: &mut Vec<Entry>, right: &mut Vec<Entry>) -> bool {
    let left_low = left.iter().enumerate().min_by_key(|(_, entry)| entry.id.priority());
    let right_low = right.iter().enumerate().min_by_key(|(_, entry)| entry.id.priority());
    match (left_low, right_low) {
        (Some((left_index, left_entry)), Some((right_index, right_entry))) => {
            if right_entry.id.priority() < left_entry.id.priority() {
                right.remove(right_index);
            } else {
                left.remove(left_index);
            }
            true
        }
        (Some((index, _)), None) => {
            left.remove(index);
            true
        }
        (None, Some((index, _))) => {
            right.remove(index);
            true
        }
        (None, None) => false,
    }
}

/// Drop the effort a segment carries, leaving its name. Returns whether one was
/// dropped.
fn drop_effort(left: &mut [Entry], right: &mut [Entry]) -> bool {
    for entry in left.iter_mut().chain(right.iter_mut()) {
        if let Some(trim_len) = entry.effort_trim_len.take() {
            entry.text.to_mut().truncate(trim_len);
            entry.width = text_width(&entry.text);
            return true;
        }
    }
    false
}
