//! Per-session persona selection, inheritance by child sessions, and the
//! lock-free `persona` runtime command.
//!
//! A session follows the default persona (`[persona] active`) unless it holds
//! its own selection, which may name a project persona of its working
//! directory. Nothing here edits a prompt: a change bumps [`generation`], and
//! each agent re-resolves at its next turn start, so a running turn keeps its
//! cached prefix and a switch moves it at most once.
//!
//! Only a session with its own selection or a name-only worker has an entry;
//! every other session follows the default, whose reply language is kept once
//! for all of them. So an agent that ends without cleanup leaves nothing
//! behind, and the entries that exist end with their session or worker.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, RwLock};

use anyhow::{Result, bail};
use serde_json::Value;

use crate::config::Language;
use crate::persona::{self, RenderMode, ResolvedPersona, Selector, ops};

#[derive(Debug, Clone, Default)]
struct SessionPersona {
    /// The session's own selection; `None` follows the default persona.
    selector: Option<String>,
    mode: RenderMode,
    /// The working directory the session's persona was last applied in; the
    /// command resolves `project:` selectors against it.
    working_dir: Option<PathBuf>,
    /// The reply language of the persona applied last.
    applied_language: Option<Language>,
}

static SESSIONS: LazyLock<RwLock<HashMap<String, SessionPersona>>> = LazyLock::new(|| RwLock::new(HashMap::new()));
static GENERATION: AtomicU64 = AtomicU64::new(0);
/// The default persona as an agent last applied it: its selector and reply
/// language. Valid only while `[persona] active` still names that selector.
static DEFAULT_APPLIED: RwLock<Option<(String, Option<Language>)>> = RwLock::new(None);

const USAGE: &str = "Usage: /persona [status | list | show [persona] | use <id> | session <persona|reset> | reset | new <persona> [--from <persona>] | set <persona> <key> [value] | delete <persona> | validate <persona>]";

/// Moves whenever a selection or a persona file changes through this daemon.
/// An agent compares it at turn start and re-resolves only when it moved.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

fn bump() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

fn read<R>(f: impl FnOnce(&HashMap<String, SessionPersona>) -> R) -> R {
    f(&SESSIONS.read().unwrap_or_else(|poisoned| poisoned.into_inner()))
}

fn write<R>(f: impl FnOnce(&mut HashMap<String, SessionPersona>) -> R) -> R {
    f(&mut SESSIONS.write().unwrap_or_else(|poisoned| poisoned.into_inner()))
}

/// Give a session its own persona, or `None` to follow the default again.
/// Applies from the session's next turn.
pub fn set_session_persona(session_id: &str, selector: Option<String>) {
    if selector.is_none() {
        let changed = write(|sessions| match sessions.get_mut(session_id) {
            Some(entry) if entry.selector.is_some() => {
                entry.selector = None;
                true
            }
            _ => false,
        });
        if changed {
            bump();
        }
        return;
    }
    // A new entry starts with the language the session answers in now, so
    // the rest of a running turn keeps it until the next turn re-applies.
    let current_language = applied_language(session_id);
    write(|sessions| {
        let entry = sessions
            .entry(session_id.to_string())
            .or_insert_with(|| SessionPersona {
                applied_language: current_language,
                ..SessionPersona::default()
            });
        entry.selector = selector;
    });
    bump();
}

/// Copy the parent's selection onto a newly spawned child session.
///
/// A fork, side or handoff continues the conversation with the user and gets
/// the full persona; a `task` or `swarm` worker reports to its parent and gets
/// only the name (`RenderMode::NameOnly`). A full-mode child of a parent that
/// follows the default needs no entry at all.
pub fn inherit_session_persona(parent_session_id: &str, child_session_id: &str, mode: RenderMode) {
    write(|sessions| {
        let selector = sessions.get(parent_session_id).and_then(|entry| entry.selector.clone());
        if selector.is_none() && mode == RenderMode::Full {
            return;
        }
        let child = sessions.entry(child_session_id.to_string()).or_default();
        child.selector = selector;
        child.mode = mode;
    });
}

/// The persona a session uses now and how much of it its prompt carries.
pub fn resolve_for_session(session_id: &str, working_dir: Option<&Path>) -> (ResolvedPersona, RenderMode) {
    let (selector, mode) = read(|sessions| match sessions.get(session_id) {
        Some(entry) => (entry.selector.clone(), entry.mode),
        None => (None, RenderMode::Full),
    });
    (persona::resolve(selector.as_deref(), working_dir), mode)
}

/// A key of what a persona puts in the static prompt. Equal keys render the
/// same bytes, so an agent keeps this instead of a copy of the section.
pub fn applied_key(applied: &ResolvedPersona, mode: RenderMode) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    applied.name.hash(&mut hasher);
    match mode {
        RenderMode::Full => applied.section.hash(&mut hasher),
        RenderMode::NameOnly => 0u8.hash(&mut hasher),
    }
    hasher.finish()
}

/// Record what an agent applied, so the command and the language resolution
/// see the same persona the prompt carries. A session that follows the
/// default gets no entry: the default's language is recorded once instead.
pub fn record_applied(session_id: &str, working_dir: Option<&Path>, applied: &ResolvedPersona) {
    if let Some(warning) = &applied.warning {
        crate::logging::warn(&format!("Session {session_id}: {warning}"));
    }
    let follows_default = write(|sessions| match sessions.get_mut(session_id) {
        Some(entry) if entry.selector.is_none() && entry.mode == RenderMode::Full => {
            sessions.remove(session_id);
            true
        }
        Some(entry) => {
            entry.working_dir = working_dir.map(Path::to_path_buf);
            entry.applied_language = applied.language;
            false
        }
        None => true,
    });
    if follows_default {
        *DEFAULT_APPLIED.write().unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some((applied.selector.clone(), applied.language));
    }
}

/// The reply language of the persona the session's prompt carries.
pub fn applied_language(session_id: &str) -> Option<Language> {
    if let Some(entry_language) = read(|sessions| sessions.get(session_id).map(|entry| entry.applied_language)) {
        return entry_language;
    }
    let configured = persona::configured_selector();
    let configured = configured.as_deref().unwrap_or(persona::BUILTIN_ID);
    let default = DEFAULT_APPLIED.read().unwrap_or_else(|poisoned| poisoned.into_inner());
    match default.as_ref() {
        Some((selector, language)) if selector == configured => *language,
        _ => None,
    }
}

/// Drop guard that forgets a worker session's persona entry when the worker ends.
pub struct WorkerPersonaGuard(String);

impl Drop for WorkerPersonaGuard {
    fn drop(&mut self) {
        forget_session(&self.0);
    }
}

/// Inherit the parent's persona in `NameOnly` mode for a worker session and
/// forget the entry when the returned guard drops.
pub fn scoped_worker_persona(parent_session_id: &str, child_session_id: &str) -> WorkerPersonaGuard {
    inherit_session_persona(parent_session_id, child_session_id, RenderMode::NameOnly);
    WorkerPersonaGuard(child_session_id.to_string())
}

/// Drop a session's entry when the session or the worker ends.
pub fn forget_session(session_id: &str) {
    write(|sessions| sessions.remove(session_id));
}

/// Execute `/persona` lock-free: selections and edits never wait for a turn,
/// and they reach the prompt at the session's next turn start.
pub fn command(session_id: &str, args: &[String]) -> Result<(Value, String)> {
    let (own, recorded_dir) = read(|sessions| match sessions.get(session_id) {
        Some(entry) => (entry.selector.clone(), entry.working_dir.clone()),
        None => (None, None),
    });
    // A session that follows the default has no entry; its stored metadata
    // names the directory `project:` selectors resolve in.
    let working_dir = match recorded_dir {
        Some(dir) => Some(dir),
        None => match crate::session::Session::lightweight_working_directory(session_id) {
            Ok(dir) => dir.map(PathBuf::from),
            Err(_) => None,
        },
    };
    let own = own.as_deref();
    let dir = working_dir.as_deref();
    let words: Vec<&str> = args
        .iter()
        .map(|arg| arg.trim())
        .filter(|arg| !arg.is_empty())
        .collect();
    // Only the selector positions name a store; `use` has its own refusal.
    let selectors: Vec<&str> = match words.as_slice() {
        ["new", selector, "--from", from] => vec![*selector, *from],
        [verb, selector, ..] if *verb != "use" => vec![*selector],
        _ => Vec::new(),
    };
    if dir.is_none() && selectors.iter().any(|word| word.starts_with("project:")) {
        bail!(
            "this session has no saved working directory yet, so project personas cannot be found; select one after its first message"
        );
    }
    match words.as_slice() {
        [] | ["status"] => Ok(ops::status(own, dir)),
        ["list"] => Ok(ops::list(own, dir)),
        ["show"] => ops::show(None, own, dir),
        ["show", selector] => ops::show(Some(selector), own, dir),
        ["validate", selector] => ops::validate(selector, dir),
        ["session", "reset"] => {
            set_session_persona(session_id, None);
            let (data, text) = ops::status(None, dir);
            Ok((
                data,
                format!("Session persona cleared; the default applies from the next turn.\n{text}"),
            ))
        }
        ["session", raw] => {
            let selector = Selector::parse(raw)?;
            if !selector.is_builtin() {
                persona::store::load(&selector, dir)?;
            }
            let selector = selector.to_string();
            crate::config::Managed::current().persona(&selector)?;
            set_session_persona(session_id, Some(selector.clone()));
            let (data, text) = ops::status(Some(&selector), dir);
            Ok((data, format!("{text}\nApplies from the next turn.")))
        }
        ["use", id] => changed(ops::use_global(id, dir)),
        ["reset"] => changed(ops::reset_global()),
        ["new", selector] => changed(ops::create(selector, None, dir)),
        ["new", selector, "--from", from] => changed(ops::create(selector, Some(from), dir)),
        ["set", selector, key, value @ ..] => changed(ops::set(selector, key, &value.join(" "), dir)),
        ["delete", selector] => changed(ops::delete(selector, dir)),
        _ => bail!("{USAGE}"),
    }
}

/// A verb that changed a persona file or the default: every agent
/// re-resolves at its next turn start.
fn changed(result: Result<(Value, String)>) -> Result<(Value, String)> {
    let reply = result?;
    bump();
    Ok(reply)
}

#[cfg(test)]
#[path = "persona_session_tests.rs"]
mod tests;
