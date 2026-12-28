//! Files a person wrote that exist and could not be used.
//!
//! An `mcp.json` with a syntax error contributes no servers and a skill without
//! a header is not listed, which looks the same as not having written them.
//! What went wrong is kept here for the command that lists the rest.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// What the file was meant to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Mcp,
    Skill,
    Agent,
}

static FILES: Mutex<BTreeMap<(Kind, PathBuf), String>> = Mutex::new(BTreeMap::new());

fn files() -> MutexGuard<'static, BTreeMap<(Kind, PathBuf), String>> {
    FILES.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What the last read of each file of this kind that failed had to say.
pub fn list(kind: Kind) -> Vec<(PathBuf, String)> {
    files()
        .iter()
        .filter(|((of, _), _)| *of == kind)
        .map(|((_, path), why)| (path.clone(), why.clone()))
        .collect()
}

/// The files a session in `working_dir` could have used, as `path` and `reason`.
/// The daemon also serves other folders, whose files are not this session's.
pub fn for_session(kind: Kind, working_dir: Option<&Path>) -> Vec<serde_json::Value> {
    let mut roots: Vec<PathBuf> = working_dir.map(Path::to_path_buf).into_iter().collect();
    roots.extend(crate::storage::horon_agent_dir());
    for home in [".claude", ".claude.json", ".agents", ".codex"] {
        roots.extend(crate::storage::user_home_path(home));
    }
    list(kind)
        .into_iter()
        .filter(|(path, _)| roots.iter().any(|root| path.starts_with(root)))
        .map(|(path, reason)| serde_json::json!({"path": path, "reason": reason}))
        .collect()
}

/// Print a warning for each file of this kind on standard error.
pub fn warn_on_stderr(kind: Kind) {
    for (path, why) in list(kind) {
        eprintln!("warning: {} is not used, or not all of it: {why}", path.display());
    }
}

/// Record how reading `path` went. An error may also be about a part of it.
pub(crate) fn note<T>(kind: Kind, path: &Path, result: &anyhow::Result<T>) {
    let mut files = files();
    match result {
        // Nearly every file is fine, and then there is nothing to look up.
        Ok(_) if files.is_empty() => {}
        Ok(_) => {
            files.remove(&(kind, path.to_path_buf()));
        }
        Err(error) => {
            files.insert((kind, path.to_path_buf()), error.to_string());
        }
    }
}
