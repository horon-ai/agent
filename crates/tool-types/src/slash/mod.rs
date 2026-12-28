//! The slash command catalog every Horon client lists from: names,
//! descriptions, the fixed words of an argument, and an icon.
//!
//! The terminal client and the ACP adapter both read it, so a command added
//! here reaches the terminal's popup and Tern's `/` menu together.

pub mod describe;
pub mod file;
mod icon;
pub mod words;

pub use icon::icon;

/// The commands a client answers itself, by the name typed after the slash.
pub const BUILTIN_NAMES: &[&str] = &[
    "archived",
    "artifact",
    "clear",
    "clear-context",
    "commit",
    "compact",
    "copy",
    "diff",
    "effort",
    "exit",
    "export",
    "fork",
    "help",
    "jobs",
    "keys",
    "language",
    "links",
    "live",
    "mcp",
    "model",
    "new",
    "note",
    "pin",
    "queue",
    "quit",
    "record",
    "rename",
    "replay",
    "resume",
    "retry",
    "session",
    "settings",
    "side",
    "skills",
    "stats",
    "swarm",
    "switch",
    "timezone",
    "todo",
    "tools",
    "unpin",
    "update",
    "voice",
];

/// The levels `/effort` takes, lowest first.
pub const EFFORT_LEVELS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// The built-in name another spelling stands for.
pub fn builtin_name(typed: &str) -> Option<&'static str> {
    let name = match typed {
        "branch" => "fork",
        "btw" => "side",
        "todos" => "todo",
        "tz" => "timezone",
        other => other,
    };
    BUILTIN_NAMES.iter().copied().find(|known| *known == name)
}
