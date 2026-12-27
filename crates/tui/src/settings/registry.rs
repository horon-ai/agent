//! The declared settings.
//!
//! One row per key, and nothing else: the registry is the single place a key,
//! its type, its default, its environment variable and its UI labels appear.
//! The loader rejects unknown keys against this table, so a typo in a settings
//! file produces a warning naming the key instead of a value that silently
//! never applies.

use std::ops::RangeInclusive;

use super::SettingValue;

/// A setting's value shape.
///
/// [`SettingKind::Enum`] is a string restricted to the listed values; the list
/// is also what a settings overlay draws as choices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    Bool,
    Text,
    Enum(&'static [&'static str]),
    Number,
    Array,
}

impl SettingKind {
    /// How a warning names this shape.
    pub fn label(self) -> String {
        match self {
            Self::Bool => "a boolean".to_string(),
            Self::Text => "a string".to_string(),
            Self::Enum(values) => format!("one of {}", values.join(", ")),
            Self::Number => "a number".to_string(),
            Self::Array => "an array of strings".to_string(),
        }
    }
}

/// Labels a settings overlay uses to group and explain a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiMeta {
    /// Top-level tab, for example `Appearance`.
    pub tab: &'static str,
    /// Group inside the tab.
    pub group: &'static str,
    /// Human-readable name.
    pub label: &'static str,
    /// One sentence explaining what the key changes.
    pub description: &'static str,
}

/// A default value that can live in a `static` table.
#[derive(Debug, Clone, Copy)]
pub enum DefaultValue {
    Bool(bool),
    Text(&'static str),
    Number(i64),
    List(&'static [&'static str]),
}

impl DefaultValue {
    /// The value the lowest layer starts with.
    pub fn value(self) -> SettingValue {
        match self {
            Self::Bool(value) => SettingValue::Bool(value),
            Self::Text(value) => SettingValue::Str(value.to_string()),
            Self::Number(value) => SettingValue::Number(value),
            Self::List(items) => SettingValue::List(items.iter().map(|item| (*item).to_string()).collect()),
        }
    }
}

/// One declared setting.
#[derive(Debug, Clone, Copy)]
pub struct SettingSpec {
    /// Dot path, for example `statusline.preset`.
    pub id: &'static str,
    /// Accepted shape.
    pub kind: SettingKind,
    /// Environment variable that overrides every file.
    pub env: &'static str,
    /// Value used when no layer sets the key.
    pub default: DefaultValue,
    /// Labels for the settings overlay.
    pub ui: UiMeta,
}

impl SettingSpec {
    /// The default value for this key.
    pub fn default_value(&self) -> SettingValue {
        self.default.value()
    }

    /// The numbers this key means something at. A file may hold any number, and
    /// one outside the range leaves the default in force; the settings screen
    /// refuses it before it is saved.
    pub fn range(&self) -> Option<RangeInclusive<i64>> {
        use super::motion::{MAX_MAX_FPS, MAX_SPINNER_INTERVAL, MIN_MAX_FPS, MIN_SPINNER_INTERVAL};
        match self.id {
            "motion.spinner_interval" => Some(MIN_SPINNER_INTERVAL..=MAX_SPINNER_INTERVAL),
            "motion.max_fps" => Some(MIN_MAX_FPS..=MAX_MAX_FPS),
            "statusline.path_max" | "statusline.context_window" | "transcript.tool_output_lines" => Some(0..=i64::MAX),
            // The daemon checks its own numbers and names their range.
            _ => None,
        }
    }

    /// Whether `value` has the declared shape.
    ///
    /// An enum checks membership, not just the string type: a value outside the
    /// list would otherwise reach a consumer that only handles the listed ones.
    pub fn accepts(&self, value: &SettingValue) -> bool {
        match (self.kind, value) {
            (SettingKind::Bool, SettingValue::Bool(_)) => true,
            (SettingKind::Text, SettingValue::Str(raw)) => {
                if self.id == "timezone" {
                    horon_agent_tool_types::TimezoneSetting::parse_strict(raw).is_ok()
                } else {
                    true
                }
            }
            (SettingKind::Enum(values), SettingValue::Str(value)) => values.contains(&value.as_str()),
            (SettingKind::Number, SettingValue::Number(_)) => true,
            (SettingKind::Array, SettingValue::List(_)) => true,
            _ => false,
        }
    }
}

const LANGUAGES: &[&str] = &["auto", "en", "ko", "jp", "zh", "es"];
const SYMBOLS: &[&str] = &["unicode", "nerd", "ascii"];
const STATUSLINE_PRESETS: &[&str] = &["default", "minimal", "custom"];
const CHANGE_PALETTES: &[&str] = &["theme", "accessible"];
const COLOR_DEPTHS: &[&str] = crate::theme::ColorSetting::VALUES;
const STATUSLINE_SEPARATORS: &[&str] = &["preset", "dot", "bar"];
const STATUSLINE_BACKGROUNDS: &[&str] = &["theme", "terminal"];

/// Every setting the client knows.
///
/// Kept small on purpose: the keys here are the ones the client needs now or in
/// the next few pieces of work (theme, symbols, status line, transcript), and a
/// key that nothing reads yet still resolves and reports where its value came
/// from, which is what the settings overlay draws.
pub const REGISTRY: &[SettingSpec] = &[
    SettingSpec {
        id: "language",
        kind: SettingKind::Enum(LANGUAGES),
        env: "HORON_TUI_LANGUAGE",
        default: DefaultValue::Text("auto"),
        ui: UiMeta {
            tab: "Appearance",
            group: "Language",
            label: "TUI language",
            description: "Interface only. Auto follows this device (fallback en); use /language reply to change generated answers.",
        },
    },
    SettingSpec {
        id: "timezone",
        kind: SettingKind::Text,
        env: "HORON_TUI_TIMEZONE",
        default: DefaultValue::Text("auto"),
        ui: UiMeta {
            tab: "Appearance",
            group: "Timezone",
            label: "Timezone",
            description: "IANA timezone for clocks, timestamps, prompts, and schedules: auto detects from this device (fallback UTC), or pin e.g. Asia/Seoul, America/New_York, UTC.",
        },
    },
    SettingSpec {
        id: "theme",
        kind: SettingKind::Text,
        env: "HORON_TUI_THEME",
        default: DefaultValue::Text("dark"),
        ui: UiMeta {
            tab: "Appearance",
            group: "Theme",
            label: "Theme",
            description: "Colour theme: a built-in theme or a file in $HORON_HOME/themes; /settings previews each choice live.",
        },
    },
    SettingSpec {
        id: "symbols",
        kind: SettingKind::Enum(SYMBOLS),
        env: "HORON_TUI_SYMBOLS",
        default: DefaultValue::Text("unicode"),
        ui: UiMeta {
            tab: "Appearance",
            group: "Glyphs",
            label: "Symbol set",
            description: "Unicode, Nerd Font or plain ASCII glyphs.",
        },
    },
    SettingSpec {
        id: "motion.preset",
        kind: SettingKind::Enum(super::motion::MODES),
        env: "HORON_TUI_MOTION_PRESET",
        default: DefaultValue::Text("full"),
        ui: UiMeta {
            tab: "Appearance",
            group: "Motion",
            label: "Motion",
            description: "Full animates the spinner, reduced freezes it, static draws no spinner and adds no frames.",
        },
    },
    SettingSpec {
        id: "motion.spinner_interval",
        kind: SettingKind::Number,
        env: "HORON_TUI_MOTION_SPINNER_INTERVAL",
        default: DefaultValue::Number(super::motion::DEFAULT_SPINNER_INTERVAL),
        ui: UiMeta {
            tab: "Appearance",
            group: "Motion",
            label: "Spinner interval",
            description: "Milliseconds one spinner frame stays, 40 to 2000.",
        },
    },
    SettingSpec {
        id: "motion.max_fps",
        kind: SettingKind::Number,
        env: "HORON_TUI_MOTION_MAX_FPS",
        default: DefaultValue::Number(super::motion::DEFAULT_MAX_FPS),
        ui: UiMeta {
            tab: "Appearance",
            group: "Motion",
            label: "Max FPS",
            description: "Most frames a second a streaming turn draws, 1 to 240.",
        },
    },
    SettingSpec {
        id: "appearance.changes",
        kind: SettingKind::Enum(CHANGE_PALETTES),
        env: "HORON_TUI_CHANGES",
        default: DefaultValue::Text("theme"),
        ui: UiMeta {
            tab: "Appearance",
            group: "Colour",
            label: "Change colours",
            description: "Additions and removals in the theme's own pair, or an accessible pair that stays apart for colour-vision differences.",
        },
    },
    SettingSpec {
        id: "appearance.colors",
        kind: SettingKind::Enum(COLOR_DEPTHS),
        env: "HORON_TUI_APPEARANCE_COLORS",
        default: DefaultValue::Text("auto"),
        ui: UiMeta {
            tab: "Appearance",
            group: "Colour",
            label: "Terminal colours",
            description: "How many colours the terminal shows: auto reads NO_COLOR, COLORTERM and TERM; truecolor, 256 and 16 force a depth; none draws text attributes only.",
        },
    },
    SettingSpec {
        id: "title.enabled",
        kind: SettingKind::Bool,
        env: "HORON_TUI_TITLE_ENABLED",
        default: DefaultValue::Bool(true),
        ui: UiMeta {
            tab: "Appearance",
            group: "Window",
            label: "Manage window title",
            description: "Let Horon name the terminal window. Changes apply on the next launch.",
        },
    },
    SettingSpec {
        id: "title.state",
        kind: SettingKind::Bool,
        env: "HORON_TUI_TITLE_STATE",
        default: DefaultValue::Bool(false),
        ui: UiMeta {
            tab: "Appearance",
            group: "Window",
            label: "Title state",
            description: "Append running, waiting or idle to the window title; off keeps the session name alone.",
        },
    },
    SettingSpec {
        id: "statusline.preset",
        kind: SettingKind::Enum(STATUSLINE_PRESETS),
        env: "HORON_TUI_STATUSLINE_PRESET",
        default: DefaultValue::Text("default"),
        ui: UiMeta {
            tab: "Status line",
            group: "Layout",
            label: "Preset",
            description: "Named arrangement of the status line segments.",
        },
    },
    SettingSpec {
        id: "statusline.left",
        kind: SettingKind::Array,
        env: "HORON_TUI_STATUSLINE_LEFT",
        default: DefaultValue::List(&["model"]),
        ui: UiMeta {
            tab: "Status line",
            group: "Layout",
            label: "Left segments",
            description: "Segments drawn from the left, in order.",
        },
    },
    SettingSpec {
        id: "statusline.right",
        kind: SettingKind::Array,
        env: "HORON_TUI_STATUSLINE_RIGHT",
        default: DefaultValue::List(&["status"]),
        ui: UiMeta {
            tab: "Status line",
            group: "Layout",
            label: "Right segments",
            description: "Segments drawn from the right, in order.",
        },
    },
    SettingSpec {
        id: "statusline.path_max",
        kind: SettingKind::Number,
        env: "HORON_TUI_STATUSLINE_PATH_MAX",
        default: DefaultValue::Number(40),
        ui: UiMeta {
            tab: "Status line",
            group: "Segments",
            label: "Path length",
            description: "Longest directory the path segment shows before it is shortened; 0 keeps it whole.",
        },
    },
    SettingSpec {
        id: "statusline.context_window",
        kind: SettingKind::Number,
        env: "HORON_TUI_STATUSLINE_CONTEXT_WINDOW",
        default: DefaultValue::Number(0),
        ui: UiMeta {
            tab: "Status line",
            group: "Segments",
            label: "Context window",
            description: "Tokens the model can hold, overriding what the runtime reports for the context percentage; 0 uses the runtime's window.",
        },
    },
    SettingSpec {
        id: "statusline.separator",
        kind: SettingKind::Enum(STATUSLINE_SEPARATORS),
        env: "HORON_TUI_STATUSLINE_SEPARATOR",
        default: DefaultValue::Text("preset"),
        ui: UiMeta {
            tab: "Status line",
            group: "Style",
            label: "Separator",
            description: "Mark between the parts: the glyph set's own (`preset`), a dot, or a bar.",
        },
    },
    SettingSpec {
        id: "statusline.background",
        kind: SettingKind::Enum(STATUSLINE_BACKGROUNDS),
        env: "HORON_TUI_STATUSLINE_BACKGROUND",
        default: DefaultValue::Text("theme"),
        ui: UiMeta {
            tab: "Status line",
            group: "Style",
            label: "Background",
            description: "The theme's bottom-line colour, or the terminal's own background unpainted.",
        },
    },
    SettingSpec {
        id: "terminal.progress",
        kind: SettingKind::Bool,
        env: "HORON_TUI_TERMINAL_PROGRESS",
        default: DefaultValue::Bool(false),
        ui: UiMeta {
            tab: "Appearance",
            group: "Terminal",
            label: "Tab progress",
            description: "Report a turn's progress to the terminal's tab and taskbar (OSC 9;4), where the terminal supports it.",
        },
    },
    SettingSpec {
        id: "terminal.program_status",
        kind: SettingKind::Bool,
        env: "HORON_TUI_TERMINAL_PROGRAM_STATUS",
        default: DefaultValue::Bool(false),
        ui: UiMeta {
            tab: "Appearance",
            group: "Terminal",
            label: "Program status",
            description: "Report activity, input requests, completion and failures to Herdr or a terminal supporting OSC 7501. On by default in Herdr and Orca panes.",
        },
    },
    SettingSpec {
        id: "editor.submit_on_enter",
        kind: SettingKind::Bool,
        env: "HORON_TUI_EDITOR_SUBMIT_ON_ENTER",
        default: DefaultValue::Bool(true),
        ui: UiMeta {
            tab: "Editor",
            group: "Keys",
            label: "Enter sends",
            description: "Off makes Enter insert a newline. Use Alt+S to send with the default keys.",
        },
    },
    SettingSpec {
        id: "editor.vim",
        kind: SettingKind::Bool,
        env: "HORON_TUI_EDITOR_VIM",
        default: DefaultValue::Bool(false),
        ui: UiMeta {
            tab: "Editor",
            group: "Keys",
            label: "Vim keys",
            description: "Edit the draft with Vim's normal, visual and insert modes. Esc leaves insert mode first, then stops the turn.",
        },
    },
    SettingSpec {
        id: "editor.suggestions",
        kind: SettingKind::Bool,
        env: "HORON_TUI_EDITOR_SUGGESTIONS",
        default: DefaultValue::Bool(false),
        ui: UiMeta {
            tab: "Editor",
            group: "Suggestions",
            label: "Local suggestions",
            description: "Offer a ghost completion of the draft from drafts sent before this one; nothing leaves the client.",
        },
    },
    SettingSpec {
        id: "transcript.tool_output_lines",
        kind: SettingKind::Number,
        env: "HORON_TUI_TRANSCRIPT_TOOL_OUTPUT_LINES",
        default: DefaultValue::Number(3),
        ui: UiMeta {
            tab: "Transcript",
            group: "Content",
            label: "Tool output lines",
            description: "Rows of a finished tool call's output shown under its line; 0 hides the preview.",
        },
    },
    SettingSpec {
        id: "transcript.show_tool_activity",
        kind: SettingKind::Bool,
        env: "HORON_TUI_TRANSCRIPT_SHOW_TOOL_ACTIVITY",
        default: DefaultValue::Bool(true),
        ui: UiMeta {
            tab: "Transcript",
            group: "Content",
            label: "Show tool activity",
            description: "Draw the record of finished tool calls; off keeps a call that is running or waiting \
                          for approval visible.",
        },
    },
    SettingSpec {
        id: "transcript.mouse_scroll",
        kind: SettingKind::Bool,
        env: "HORON_TUI_TRANSCRIPT_MOUSE_SCROLL",
        default: DefaultValue::Bool(true),
        ui: UiMeta {
            tab: "Transcript",
            group: "Keys",
            label: "Wheel scrolls",
            description: "Give the mouse wheel to the transcript; off keeps the terminal's own text selection.",
        },
    },
    SettingSpec {
        id: "transcript.show_reasoning",
        kind: SettingKind::Bool,
        env: "HORON_TUI_TRANSCRIPT_SHOW_REASONING",
        default: DefaultValue::Bool(false),
        ui: UiMeta {
            tab: "Transcript",
            group: "Content",
            label: "Show thinking",
            description: "Keep the model's reasoning and thinking blocks in the transcript; off hides them as they stream.",
        },
    },
    SettingSpec {
        id: "transcript.markdown",
        kind: SettingKind::Bool,
        env: "HORON_TUI_TRANSCRIPT_MARKDOWN",
        default: DefaultValue::Bool(true),
        ui: UiMeta {
            tab: "Transcript",
            group: "Content",
            label: "Markdown",
            description: "Render the model's Markdown; off draws its text with the markers as typed.",
        },
    },
    SettingSpec {
        id: "transcript.turn_usage",
        kind: SettingKind::Bool,
        env: "HORON_TUI_TRANSCRIPT_TURN_USAGE",
        default: DefaultValue::Bool(true),
        ui: UiMeta {
            tab: "Transcript",
            group: "Content",
            label: "Turn usage",
            description: "Show each completed turn's speed, cache hit rate and elapsed time under it; off hides the footer.",
        },
    },
    SettingSpec {
        id: "transcript.work_notes",
        kind: SettingKind::Bool,
        env: "HORON_TUI_TRANSCRIPT_WORK_NOTES",
        default: DefaultValue::Bool(false),
        ui: UiMeta {
            tab: "Transcript",
            group: "Content",
            label: "Work notes",
            description: "Show a few live notes about tools and background jobs while a turn runs; off keeps \
                          the transcript unchanged.",
        },
    },
    SettingSpec {
        id: "transcript.visual_blocks",
        kind: SettingKind::Bool,
        env: "HORON_TUI_TRANSCRIPT_VISUAL_BLOCKS",
        default: DefaultValue::Bool(true),
        ui: UiMeta {
            tab: "Transcript",
            group: "Content",
            label: "Visual blocks",
            description: "Draw a diagram fence's one-line flow; off draws the fence as typed.",
        },
    },
    SettingSpec {
        id: "transcript.charts",
        kind: SettingKind::Bool,
        env: "HORON_TUI_TRANSCRIPT_CHARTS",
        default: DefaultValue::Bool(true),
        ui: UiMeta {
            tab: "Transcript",
            group: "Content",
            label: "Charts",
            description: "Draw charts under numeric Markdown tables and in chart fences; off keeps tables and fences as text.",
        },
    },
    SettingSpec {
        id: "models.shortlist",
        kind: SettingKind::Array,
        env: "HORON_TUI_MODELS_SHORTLIST",
        default: DefaultValue::List(&[]),
        ui: UiMeta {
            tab: "Editor",
            group: "Models",
            label: "Cycle list",
            description: "Model ids the cycle keys step through, in this order; leave empty to disable cycling.",
        },
    },
    SettingSpec {
        id: "voice.live_enabled",
        kind: SettingKind::Bool,
        env: "HORON_TUI_VOICE_LIVE_ENABLED",
        default: DefaultValue::Bool(false),
        ui: UiMeta {
            tab: "Editor",
            group: "Live voice",
            label: "Live voice enabled",
            description: "Opt in to /live real-time voice sessions; off leaves only keyboard input and /voice.",
        },
    },
    SettingSpec {
        id: "voice.live_adapter",
        kind: SettingKind::Text,
        env: "HORON_TUI_VOICE_LIVE_ADAPTER",
        default: DefaultValue::Text(""),
        ui: UiMeta {
            tab: "Editor",
            group: "Live voice",
            label: "Live adapter",
            description: "External live-audio adapter label (for example `command`); empty leaves live mode disabled.",
        },
    },
    SettingSpec {
        id: "voice.live_endpoint",
        kind: SettingKind::Text,
        env: "HORON_TUI_VOICE_LIVE_ENDPOINT",
        default: DefaultValue::Text(""),
        ui: UiMeta {
            tab: "Editor",
            group: "Live voice",
            label: "Live endpoint",
            description: "User-configured live voice URL (`ws://`, `wss://`, `http://`, `https://`, `unix://`); no built-in third-party endpoint.",
        },
    },
    SettingSpec {
        id: "voice.live_api_key_env",
        kind: SettingKind::Text,
        env: "HORON_TUI_VOICE_LIVE_API_KEY_ENV",
        default: DefaultValue::Text(""),
        ui: UiMeta {
            tab: "Editor",
            group: "Live voice",
            label: "Live key env",
            description: "Environment variable name holding the credential passed to `voice.live_command` as HORON_LIVE_API_KEY.",
        },
    },
    SettingSpec {
        id: "voice.live_model",
        kind: SettingKind::Text,
        env: "HORON_TUI_VOICE_LIVE_MODEL",
        default: DefaultValue::Text(""),
        ui: UiMeta {
            tab: "Editor",
            group: "Live voice",
            label: "Live model",
            description: "Optional model id forwarded to the external live voice adapter.",
        },
    },
    SettingSpec {
        id: "voice.live_command",
        kind: SettingKind::Array,
        env: "HORON_TUI_VOICE_LIVE_COMMAND",
        default: DefaultValue::List(&[]),
        ui: UiMeta {
            tab: "Editor",
            group: "Live voice",
            label: "Live command",
            description: "Executable and arguments of the opt-in JSONL live voice adapter subprocess.",
        },
    },
    SettingSpec {
        id: "voice.live_fallback_to_text",
        kind: SettingKind::Bool,
        env: "HORON_TUI_VOICE_LIVE_FALLBACK",
        default: DefaultValue::Bool(true),
        ui: UiMeta {
            tab: "Editor",
            group: "Live voice",
            label: "Text fallback",
            description: "Return seamlessly to the text composer and attached session when live audio stops or disconnects.",
        },
    },
];

/// The tab whose values the daemon owns.
///
/// These rows are not read from `tui.toml` and a confirmed value is not written
/// there: the client asks the daemon to change them, and the daemon reports the
/// value back on its settings request. They are listed apart from [`REGISTRY`]
/// so the loader never resolves them from a client file and a client file can
/// never pin a value the daemon did not apply.
pub const MEMORY_TAB: &str = "Memory";

const MEMORY_BACKENDS: &[&str] = &["off", "sharpshooter", "mnemopi", "local", "hindsight", "wiki"];

/// Settings the daemon owns and this client may change through it.
pub const DAEMON_EDITABLE: &[SettingSpec] = &[SettingSpec {
    id: "memory.backend",
    kind: SettingKind::Enum(MEMORY_BACKENDS),
    env: "HORON_AGENT_MEMORY_BACKEND",
    default: DefaultValue::Text("off"),
    ui: UiMeta {
        tab: MEMORY_TAB,
        group: "Backend",
        label: "Memory backend",
        description: "Where this machine keeps memory: chooses one store for new and running sessions and saves it in the daemon configuration.",
    },
}];

/// Where the server's existing memory schema maps to standard TUI widgets.
pub static BACKEND_CONTROLS: std::sync::LazyLock<Vec<SettingSpec>> = std::sync::LazyLock::new(|| {
    use horon_agent_sdk::{MEMORY_SETTINGS, MemorySettingKind};
    MEMORY_SETTINGS
        .iter()
        .map(|spec| {
            let (kind, default) = match spec.kind {
                MemorySettingKind::Bool { default } => (SettingKind::Bool, DefaultValue::Bool(default)),
                MemorySettingKind::Integer { default, .. } => (SettingKind::Number, DefaultValue::Number(default)),
            };
            SettingSpec {
                id: spec.key,
                kind,
                env: spec.env,
                default,
                ui: UiMeta {
                    tab: MEMORY_TAB,
                    group: spec.group,
                    label: spec.label,
                    description: spec.description,
                },
            }
        })
        .collect()
});

/// The daemon-owned spec for `id`, or `None` when the client cannot change it.
pub fn daemon_editable(id: &str) -> Option<&'static SettingSpec> {
    DAEMON_EDITABLE
        .iter()
        .chain(BACKEND_CONTROLS.iter())
        .find(|setting| setting.id == id)
}

/// The spec for `id`, or `None` when the key is not declared.
pub fn spec(id: &str) -> Option<&'static SettingSpec> {
    REGISTRY.iter().find(|setting| setting.id == id)
}

/// Every declared key, in registry order.
pub fn ids() -> impl Iterator<Item = &'static str> {
    REGISTRY.iter().map(|setting| setting.id)
}
