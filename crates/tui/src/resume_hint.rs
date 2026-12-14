//! The two lines the client leaves on the shell when it exits: how to come
//! back to the session it was showing.
//!
//! They are printed after the terminal is restored, so they land in the shell's
//! scrollback below the command that started the client. A session that holds
//! no message is never stored (the daemon persists a session lazily), so its
//! id would resume nothing and no line is printed for it. The command is the
//! one the documentation names, `horon --resume <id>`.

use horon_agent_tool_types::Language;

use crate::transcript::Item;

/// The command a person types to start the client again.
const COMMAND: &str = "horon";

/// The lines to print on exit, ending in a newline, or `None` when there is
/// nothing to resume.
///
/// `color` dims them, as a note under the shell's own output; it is off when
/// `NO_COLOR` is set.
pub(crate) fn lines(session_id: Option<&str>, items: &[Item], language: Language, color: bool) -> Option<String> {
    let session_id = session_id.filter(|id| !id.trim().is_empty())?;
    let conversation = items
        .iter()
        .any(|item| matches!(item, Item::User(_) | Item::Assistant(_)));
    if !conversation {
        return None;
    }
    let header = crate::i18n::ui(language, crate::i18n::UiKey::ExitResumeHint);
    let command = format!("{COMMAND} --resume {session_id}");
    Some(if color {
        format!("\x1b[2m{header}\x1b[0m\n\x1b[2m{command}\x1b[0m\n")
    } else {
        format!("{header}\n{command}\n")
    })
}

/// Whether the exit lines may carry colour, per the `NO_COLOR` convention:
/// any non-empty value turns it off.
pub(crate) fn color_allowed(no_color: Option<&std::ffi::OsStr>) -> bool {
    no_color.is_none_or(|value| value.is_empty())
}

#[cfg(test)]
#[path = "resume_hint_tests.rs"]
mod tests;
