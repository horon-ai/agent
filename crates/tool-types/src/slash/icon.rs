//! The icon of a slash command, as a Nerd Font codepoint.
//!
//! The glyphs follow the ones omp gives its commands of the same meaning, so
//! the two menus read alike side by side in Tern, which draws a private-use
//! codepoint with its own icon font.

/// The icon a menu shows beside `command`.
///
/// Skills (`skill:<name>`) and package commands (`<package>:<command>`) take
/// the icon of their kind; a command file, whose name can be anything, takes
/// the generic one.
pub fn icon(command: &str) -> char {
    match command {
        "advisor" => '\u{ea70}',
        "agents" | "agent_models" | "subagent" | "subagents" | "subagent_model" | "swarm" => '\u{f0c0}',
        "archived" => '\u{f187}',
        "artifact" => '\u{f15b}',
        "auth" => '\u{f090}',
        "autojudge" | "judge" => '\u{f0e3}',
        "autoreview" | "review" => '\u{f06e}',
        "clear" | "clear-context" | "trim" => '\u{f12d}',
        "commit" => '\u{f417}',
        "compact" => '\u{f066}',
        "context" => '\u{f200}',
        "continue" | "resume_all" => '\u{f04b}',
        "copy" => '\u{f0c5}',
        "diff" => '\u{f440}',
        "dirs" => '\u{f115}',
        "effort" => '\u{f0e4}',
        "exit" | "quit" => '\u{f011}',
        "export" => '\u{f08e}',
        "fast" => '\u{f0e7}',
        "fork" => '\u{f126}',
        "goal" => '\u{f140}',
        "help" | "commands" | "side" => '\u{f059}',
        "info" => '\u{f05a}',
        "initiatives" => '\u{f14e}',
        "irc" => '\u{f0e6}',
        "jobs" => '\u{f013}',
        "keys" => '\u{f11c}',
        "language" => '\u{f1ab}',
        "links" => '\u{f0c1}',
        "live" | "voice" => '\u{f130}',
        "logout" => '\u{f08b}',
        "loop" => '\u{f021}',
        "mcp" => '\u{f1e6}',
        "memory" => '\u{f035b}',
        "model" | "models" | "modelpreset" => '\u{ec19}',
        "new" => '\u{f055}',
        "note" | "rename" => '\u{f044}',
        "observations" => '\u{f0ea}',
        "overnight" => '\u{f186}',
        "persona" => '\u{f007}',
        "pin" | "unpin" => '\u{f08d}',
        "plan" => '\u{f2d2}',
        "productivity" | "stats" => '\u{f080}',
        "queue" => '\u{f01c}',
        "record" => '\u{f111}',
        "refresh_model_list" | "server_reload" => '\u{f0709}',
        "remote" => '\u{f109}',
        "replay" => '\u{f144}',
        "resources" => '\u{f108}',
        "resume" => '\u{f02da}',
        "retry" => '\u{f044e}',
        "session" => '\u{f0051}',
        "settings" => '\u{f1de}',
        "skills" => '\u{f0eb}',
        "switch" => '\u{f04e1}',
        "timezone" => '\u{f0ac}',
        "todo" => '\u{f0ae}',
        "tools" => '\u{f0ad}',
        "transport" => '\u{f1e0}',
        "update" => '\u{f019}',
        skill if skill.starts_with("skill:") => '\u{f0eb}',
        package if package.contains(':') => '\u{f487}',
        _ => GENERIC,
    }
}

/// The icon of a command that has none of its own.
pub(super) const GENERIC: char = '\u{ea85}';
