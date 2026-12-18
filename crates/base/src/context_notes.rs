//! Session-scoped working notes kept beside the session id.
//!
//! The notes are a small markdown file the model maintains through the
//! `context_notes` tool: a compact index of what it must not forget (a goal, a
//! checklist, a decision). They are read back into every request's dynamic
//! system prompt by `Agent::build_system_prompt_split`, so they cost no cached
//! prefix, and cleared with the conversation branch that produced them.

use crate::storage;
use anyhow::Result;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

const MAX_CACHE_ENTRIES: usize = 256;

/// Bounded write-through cache keyed by the resolved notes path, including
/// `None` for absent files so requests skip repeated ENOENT syscalls.
static CACHE: LazyLock<Mutex<HashMap<PathBuf, Option<String>>>> = LazyLock::new(Default::default);

fn cache() -> MutexGuard<'static, HashMap<PathBuf, Option<String>>> {
    CACHE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn cache_insert(path: PathBuf, value: Option<String>) {
    let mut map = cache();
    if map.len() >= MAX_CACHE_ENTRIES && !map.contains_key(&path) {
        map.clear();
    }
    map.insert(path, value);
}

pub(crate) fn invalidate_path(path: &Path) {
    cache().remove(path);
}

/// Session ids that may name a notes file. The id becomes a file name, so
/// anything outside this set could escape the notes directory.
fn validate_session_id(session_id: &str) -> Result<()> {
    let valid = !session_id.is_empty()
        && session_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'));
    if !valid {
        anyhow::bail!("Invalid session id for context notes: {session_id}");
    }
    Ok(())
}

/// Path of a session's notes file.
pub fn notes_path(session_id: &str) -> Result<PathBuf> {
    validate_session_id(session_id)?;
    Ok(storage::horon_agent_dir()?
        .join("context-notes")
        .join(format!("{session_id}.md")))
}

/// The stored notes, or `None` when this session has never written any.
pub fn load(session_id: &str) -> Result<Option<String>> {
    let path = notes_path(session_id)?;
    if let Some(cached) = cache().get(&path) {
        return Ok(cached.clone());
    }
    let value = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err.into()),
    };
    cache_insert(path, value.clone());
    Ok(value)
}

/// Replaces the notes with `text`.
pub fn save(session_id: &str, text: &str) -> Result<()> {
    let path = notes_path(session_id)?;
    if let Err(err) = storage::write_bytes(&path, text.as_bytes()) {
        invalidate_path(&path);
        return Err(err);
    }
    cache_insert(path, Some(text.to_string()));
    Ok(())
}

/// Removes the notes file. A session without notes is not an error.
pub fn clear(session_id: &str) -> Result<()> {
    let path = notes_path(session_id)?;
    match std::fs::remove_file(&path) {
        Ok(()) => {
            cache_insert(path, None);
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            cache_insert(path, None);
            Ok(())
        }
        Err(err) => {
            invalidate_path(&path);
            Err(err.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_a_session_id_that_could_leave_the_notes_directory() {
        for id in ["", "../escape", "a/b", "a.b", "a b"] {
            assert!(notes_path(id).is_err(), "{id:?} must not name a notes file");
        }
        assert!(notes_path("session-1_ok").is_ok());
    }
}
