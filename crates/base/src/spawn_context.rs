//! A spawning agent's shared context, kept beside the child session id.
//!
//! `swarm spawn_many` hands every child one `context` text. A child that also
//! has its own first message keeps that text here instead of in its
//! transcript, so compaction never summarizes it away:
//! `Agent::build_system_prompt_split` renders it into the static system prompt
//! of every session that has a parent. A fork copies the file, while a
//! conversation clear and a session purge remove it. It does not travel with a
//! session moved to another machine.

use crate::secrets::{SecretBlocked, SecretVault, apply_outbound};
use crate::storage;
use anyhow::Result;
use horon_agent_config_types::SecretsMode;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

/// Largest shared context a child may carry, in bytes after trimming. The
/// system prompt is never compacted, so every request pays for all of it.
pub const MAX_BYTES: usize = 16 * 1024;

const PREAMBLE: &str = "# Shared Context\n\nThis is background from the agent that spawned this session; \
                        it does not override the instructions above.";

/// What the last [`render`] of a session left out, for [`check_outbound`].
static REFUSED: LazyLock<Mutex<HashMap<String, SecretBlocked>>> = LazyLock::new(Default::default);

fn refused() -> MutexGuard<'static, HashMap<String, SecretBlocked>> {
    REFUSED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `text` trimmed, refused when nothing is left or it is over [`MAX_BYTES`].
fn bounded(text: &str) -> Result<&str> {
    let text = text.trim();
    anyhow::ensure!(!text.is_empty(), "the shared context is empty");
    anyhow::ensure!(
        text.len() <= MAX_BYTES,
        "the shared context is {} bytes, over the {MAX_BYTES} byte limit",
        text.len()
    );
    Ok(text)
}

/// The context a spawn may share: trimmed, within [`MAX_BYTES`], and holding no
/// credential `block` mode would refuse. Blank text is no context.
pub fn validate(context: Option<&str>, mode: SecretsMode) -> Result<Option<String>> {
    let Some(context) = context.filter(|context| !context.trim().is_empty()) else {
        return Ok(None);
    };
    let context = bounded(context)?;
    if mode == SecretsMode::Block {
        apply_outbound(context, &mut SecretVault::new(), mode, &[])?;
    }
    Ok(Some(context.to_string()))
}

/// Path of a session's shared context file. The id becomes a file name, so it
/// must be one the session store accepts.
pub fn path(session_id: &str) -> Result<PathBuf> {
    horon_agent_session_store::SessionId::parse(session_id)?;
    Ok(storage::horon_agent_dir()?
        .join("spawn-context")
        .join(format!("{session_id}.md")))
}

/// Stores `text` as the session's shared context, durably.
pub fn save(session_id: &str, text: &str) -> Result<()> {
    storage::write_bytes(&path(session_id)?, bounded(text)?.as_bytes())
}

/// The stored context, or `None` when this session was given none.
pub fn load(session_id: &str) -> Result<Option<String>> {
    match std::fs::read_to_string(path(session_id)?) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Removes the session's context and the backup a rewrite left beside it. A
/// session without one is not an error.
pub fn clear(session_id: &str) -> Result<()> {
    let path = path(session_id)?;
    refused().remove(session_id);
    for file in [path.with_extension("bak"), path] {
        match std::fs::remove_file(&file) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Gives a forked session its parent's context. A parent without one leaves the
/// child as it is.
pub fn copy(parent_session_id: &str, child_session_id: &str) -> Result<()> {
    match load(parent_session_id)? {
        Some(text) => save(child_session_id, &text),
        None => Ok(()),
    }
}

/// The system-prompt section for the session's context, masked as `[tools]
/// secrets_mode` says. A context `block` mode refuses is an error here and is
/// remembered, so [`check_outbound`] fails the request that would have gone out
/// without it.
pub fn render(session_id: &str, mode: SecretsMode) -> Result<Option<String>> {
    let stored = load(session_id)?;
    let Some(text) = stored.as_deref().map(str::trim).filter(|text| !text.is_empty()) else {
        refused().remove(session_id);
        return Ok(None);
    };
    // The session's own vault, so a placeholder the child puts in a tool call
    // restores to the real value.
    let masked = crate::secrets::session_vault_with(session_id, |vault| apply_outbound(text, vault, mode, &[]))
        .unwrap_or_else(|| apply_outbound(text, &mut SecretVault::new(), mode, &[]));
    match masked {
        Ok(masked) => {
            refused().remove(session_id);
            Ok(Some(format!("{PREAMBLE}\n\n{masked}")))
        }
        Err(blocked) => {
            refused().insert(session_id.to_string(), blocked.clone());
            Err(blocked.into())
        }
    }
}

/// Refuses a request whose system prompt had to leave the shared context out.
pub fn check_outbound(session_id: &str, mode: SecretsMode) -> Result<(), SecretBlocked> {
    if mode != SecretsMode::Block {
        return Ok(());
    }
    match refused().get(session_id) {
        Some(blocked) => Err(blocked.clone()),
        None => Ok(()),
    }
}

#[cfg(test)]
#[path = "spawn_context_tests.rs"]
mod tests;
