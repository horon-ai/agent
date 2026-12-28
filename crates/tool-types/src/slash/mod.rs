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

/// What a line naming `skills` asks the model, with the request typed after
/// them. The first clause is the same with and without a request.
pub fn skill_message(skills: &[&str], request: &str) -> String {
    let addresses: Vec<String> = skills.iter().map(|name| format!("skill://{name}")).collect();
    let read = match addresses.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    };
    let its = if addresses.len() > 1 { "their" } else { "its" };
    if request.is_empty() {
        format!("Read {read} and follow {its} instructions.")
    } else {
        format!("Read {read} and follow {its} instructions for this request: {request}")
    }
}

/// Whether a skill of this name also answers to the bare name. One called
/// `demo review` or `dir/notes` is only reachable as `/skill:<name>`.
pub fn plain_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
}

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
