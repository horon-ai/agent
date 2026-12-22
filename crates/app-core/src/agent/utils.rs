use crate::session::GitState;
use std::path::{Path, PathBuf};

pub(super) fn trace_enabled() -> bool {
    match std::env::var("HORON_AGENT_TRACE") {
        Ok(value) => {
            let value = value.trim();
            !value.is_empty() && value != "0" && value.to_lowercase() != "false"
        }
        Err(_) => false,
    }
}

/// The repository, branch and commit `dir` is on, read from the files git keeps.
///
/// A resumed turn records this before its first request, so it starts no
/// process. Whether the tree has changes stays unanswered: only a walk over all
/// of its files tells, and a large repository would hold up the request for it.
pub(super) fn git_state_for_dir(dir: &Path) -> Option<GitState> {
    let start = std::fs::canonicalize(dir).ok()?;
    let (root, git_dir) = start
        .ancestors()
        .find_map(|folder| Some((folder, git_dir_of(folder)?)))?;
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    let (branch, commit) = match head.strip_prefix("ref:").map(str::trim) {
        Some(reference) => (
            reference.strip_prefix("refs/heads/").unwrap_or(reference),
            commit_at(&git_dir, reference),
        ),
        None => ("HEAD", as_commit(head)),
    };
    Some(GitState {
        root: root.to_string_lossy().into_owned(),
        head: commit,
        branch: Some(branch.to_string()),
        dirty: None,
    })
}

/// The git directory `folder` holds, or the one its `.git` file names when it is
/// a linked worktree or a submodule.
fn git_dir_of(folder: &Path) -> Option<PathBuf> {
    let entry = folder.join(".git");
    if entry.is_dir() {
        return Some(entry);
    }
    let text = std::fs::read_to_string(&entry).ok()?;
    Some(folder.join(text.trim().strip_prefix("gitdir:")?.trim()))
}

/// The commit a branch points to: its own file, or its line in `packed-refs`.
/// A linked worktree keeps both in the repository it belongs to.
fn commit_at(git_dir: &Path, reference: &str) -> Option<String> {
    let shared = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(path) => git_dir.join(path.trim()),
        Err(_) => git_dir.to_path_buf(),
    };
    if let Ok(commit) = std::fs::read_to_string(shared.join(reference)) {
        return as_commit(commit.trim());
    }
    let packed = std::fs::read_to_string(shared.join("packed-refs")).ok()?;
    packed
        .lines()
        .find_map(|line| as_commit(line.strip_suffix(reference)?.strip_suffix(' ')?))
}

/// `text` when it is an object id, so no other file's content is recorded as one.
fn as_commit(text: &str) -> Option<String> {
    let is_id = matches!(text.len(), 40 | 64) && text.bytes().all(|byte| byte.is_ascii_hexdigit());
    is_id.then(|| text.to_string())
}

#[cfg(test)]
#[path = "utils_tests.rs"]
mod tests;
