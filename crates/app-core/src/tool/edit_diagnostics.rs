//! What a language server says about files the model has changed.
//!
//! A change starts a check in the background, so the tool that made it answers
//! as fast as ever. New errors go to the model with the results of a later tool
//! call or, when it wants to end its turn first, before the turn ends.

use crate::bus::{Bus, BusEvent, FileTouch};
use crate::config::EditDiagnostics;
use horon_agent_lsp::{Client, Diagnostic, DiagnosticSeverity};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::task::AbortHandle;

/// How long a server may take. One that is still indexing answers late.
const CHECK_LIMIT: Duration = Duration::from_secs(30);
/// How long a report must stand before it counts as the last one.
const QUIET: Duration = Duration::from_millis(250);
/// Errors listed for one file; the others are counted.
const LISTED: usize = 10;
/// Errors kept for one file.
const KEPT: usize = 200;

/// The changed files of one session.
#[derive(Default)]
struct Files {
    /// The running check of a file, with a number that tells it from an older one.
    running: HashMap<PathBuf, (u64, AbortHandle)>,
    /// What finished checks found.
    found: HashMap<PathBuf, Vec<Diagnostic>>,
    /// The errors of a file the model has been told about, and still has.
    told: HashMap<PathBuf, Vec<String>>,
    finished: Arc<Notify>,
}

static SESSIONS: LazyLock<Mutex<HashMap<String, Files>>> = LazyLock::new(Mutex::default);

fn sessions() -> MutexGuard<'static, HashMap<String, Files>> {
    SESSIONS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Announce a changed file and have it checked.
pub(crate) fn publish(change: FileTouch) {
    check(
        &change.session_id,
        &change.path,
        crate::config::config().tools.edit_diagnostics,
    );
    Bus::global().publish(BusEvent::FileTouch(change));
}

fn check(session_id: &str, path: &Path, servers: EditDiagnostics) {
    let wanted = match servers {
        EditDiagnostics::Off => false,
        EditDiagnostics::Running => horon_agent_lsp::has_started(),
        EditDiagnostics::Start => true,
    };
    if !wanted || horon_agent_lsp::server_for_path(path).is_none() {
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    static CHECKS: AtomicU64 = AtomicU64::new(0);
    let number = CHECKS.fetch_add(1, Ordering::Relaxed);
    // Held until the check is entered, so it cannot finish before that.
    let mut sessions = sessions();
    let files = sessions.entry(session_id.to_owned()).or_default();
    files.found.remove(path);
    let finished = Arc::clone(&files.finished);
    let (session_id, file) = (session_id.to_owned(), path.to_owned());
    let task = runtime.spawn(async move {
        let errors = errors_in(&file, servers).await.unwrap_or_else(|error| {
            crate::logging::warn(&format!("Could not check {} after a change: {error:#}", file.display()));
            None
        });
        finish(&session_id, file, number, errors);
        finished.notify_waiters();
    });
    if let Some((_, older)) = files.running.insert(path.to_owned(), (number, task.abort_handle())) {
        older.abort();
    }
}

fn finish(session_id: &str, file: PathBuf, number: u64, errors: Option<Vec<Diagnostic>>) {
    let mut sessions = sessions();
    let Some(files) = sessions.get_mut(session_id) else {
        return;
    };
    if files.running.get(&file).is_none_or(|(current, _)| *current != number) {
        return;
    }
    files.running.remove(&file);
    if let Some(errors) = errors {
        files.found.insert(file, errors);
    }
}

/// The errors in the file as it is now, or `None` when no server says.
async fn errors_in(path: &Path, servers: EditDiagnostics) -> anyhow::Result<Option<Vec<Diagnostic>>> {
    // Gone again, as after a move.
    if !path.exists() {
        return Ok(None);
    }
    let client = match Client::running(path).await {
        Some(client) => client,
        None => {
            let installed = horon_agent_lsp::server_for_path(path)
                .filter(|server| servers == EditDiagnostics::Start && horon_agent_lsp::is_installed(server));
            let (Some(server), Some(folder)) = (installed, path.parent()) else {
                return Ok(None);
            };
            Client::get(server, horon_agent_lsp::workspace_root(path, server, folder)).await?
        }
    };
    let Some(mut found) = client.settled_diagnostics(path, CHECK_LIMIT, QUIET).await? else {
        return Ok(None);
    };
    found.retain(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error);
    found.sort_by_key(|error| (error.line, error.column));
    found.truncate(KEPT);
    Ok(Some(found))
}

/// Wait until every check of the session has finished, at most `limit`.
pub(crate) async fn settle(session_id: &str, limit: Duration) {
    let Some(finished) = sessions().get(session_id).map(|files| Arc::clone(&files.finished)) else {
        return;
    };
    let all = async {
        loop {
            // Taken before the look, so a check that ends in between is not missed.
            let next = finished.notified();
            if sessions().get(session_id).is_none_or(|files| files.running.is_empty()) {
                return;
            }
            next.await;
        }
    };
    if tokio::time::timeout(limit, all).await.is_err() {
        crate::logging::debug("The language server is still checking the changed files");
    }
}

/// Whether finished checks found errors that [`take`] would tell.
pub(crate) fn has_new(session_id: &str) -> bool {
    sessions().get(session_id).is_some_and(|files| {
        files.found.iter().any(|(path, errors)| {
            let told = files.told.get(path);
            errors
                .iter()
                .any(|error| is_new(told, &super::lsp::one_line(&error.message)))
        })
    })
}

/// An edit moves the errors below it, so they are told apart by their text.
fn is_new(told: Option<&Vec<String>>, message: &str) -> bool {
    told.is_none_or(|told| told.iter().all(|known| known != message))
}

/// The new errors that finished checks found, told once.
pub(crate) fn take(session_id: &str) -> Option<String> {
    let mut sessions = sessions();
    let files = sessions.get_mut(session_id)?;
    let mut found: Vec<_> = files.found.drain().collect();
    found.sort_by(|(one, _), (other, _)| one.cmp(other));
    let mut listing = String::new();
    for (path, errors) in found {
        let told = files.told.remove(&path);
        let messages: Vec<String> = errors
            .iter()
            .map(|error| super::lsp::one_line(&error.message))
            .collect();
        let new: Vec<_> = errors
            .iter()
            .zip(&messages)
            .filter(|(_, message)| is_new(told.as_ref(), message))
            .collect();
        if !new.is_empty() {
            listing.push_str(&format!("{}\n", path.display()));
        }
        for (error, message) in new.iter().take(LISTED) {
            listing.push_str(&format!("  {}:{} {message}\n", error.line, error.column));
        }
        if new.len() > LISTED {
            listing.push_str(&format!("  and {} more\n", new.len() - LISTED));
        }
        if !messages.is_empty() {
            files.told.insert(path, messages);
        }
    }
    if files.running.is_empty() && files.told.is_empty() {
        sessions.remove(session_id);
    }
    (!listing.is_empty()).then(|| {
        format!(
            "<system-reminder>\nThe language server reports new errors in files you changed. \
             Fix the ones your changes caused.\n{listing}</system-reminder>"
        )
    })
}

/// Drop what is known about a session's files and stop its checks.
pub(crate) fn forget_session(session_id: &str) {
    if let Some(files) = sessions().remove(session_id) {
        files.running.into_values().for_each(|(_, check)| check.abort());
    }
}

#[cfg(test)]
#[path = "edit_diagnostics_tests.rs"]
pub(crate) mod tests;
