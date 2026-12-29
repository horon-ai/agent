//! Where the next `bash` call of a session starts: the directory its last
//! command ended in.
//!
//! The model has seen its own `cd`, so the directory is stored with the session
//! and a session that is opened again goes on there. It belongs to the working
//! directory the session had then: a session moved to another one starts there.

use crate::session::{Session, ShellDir};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

static DIRS: LazyLock<Mutex<HashMap<String, PathBuf>>> = LazyLock::new(Mutex::default);

fn dirs() -> MutexGuard<'static, HashMap<String, PathBuf>> {
    DIRS.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn remember(session_id: &str, dir: PathBuf) {
    dirs().insert(session_id.to_string(), dir);
}

pub(crate) fn of(session_id: &str) -> Option<PathBuf> {
    dirs().get(session_id).cloned()
}

/// The session works in another directory from now on.
pub(crate) fn forget(session_id: &str) {
    dirs().remove(session_id);
}

/// Note the directory in `session`, for the agent that opens it next.
pub(crate) fn store(session: &mut Session) {
    let dir = of(&session.id).map(|dir| dir.to_string_lossy().into_owned());
    if dir.is_none() && session.shell_dir.is_none() {
        return;
    }
    session.shell_dir = dir
        .zip(session.working_dir.clone())
        .filter(|(dir, root)| dir != root)
        .map(|(dir, root)| ShellDir { root, dir });
}

/// Go on where the shell of a stored session was, unless this process knows.
pub(crate) fn adopt(session: &Session) {
    if let Some(stored) = &session.shell_dir
        && session.working_dir.as_ref() == Some(&stored.root)
    {
        dirs()
            .entry(session.id.clone())
            .or_insert_with(|| PathBuf::from(&stored.dir));
    }
}
