//! The git branch the status line names, read from the repository's `HEAD`.
//!
//! No git process is started: the branch is the `ref: refs/heads/<name>` line
//! of the `HEAD` file of the nearest repository above the working directory,
//! and a detached head is named by its short commit. The answer is kept for a
//! couple of seconds per directory, so a frame drawn while text streams reads
//! no file.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long one reading of `HEAD` is trusted.
const FRESH: Duration = Duration::from_secs(2);

/// Characters of a detached head's commit that are shown.
const SHORT_COMMIT: usize = 7;

struct CachedBranch {
    cwd: String,
    head_path: Option<PathBuf>,
    read_at: Instant,
    branch: Option<String>,
}

thread_local! {
    static CACHE: RefCell<Option<CachedBranch>> = const { RefCell::new(None) };
}

/// The branch of the repository `cwd` is in, or `None` outside one.
pub(crate) fn git_branch(cwd: Option<&str>) -> Option<String> {
    let cwd = cwd?;
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(entry) = cache.as_mut()
            && entry.cwd == cwd
        {
            if entry.read_at.elapsed() < FRESH {
                return entry.branch.clone();
            }
            // Re-read the cached `HEAD` path directly in one syscall when it is
            // still readable; walk parent directories again only if it fails or
            // no repository existed before.
            if let Some(head) = entry.head_path.as_deref()
                && let Ok(text) = crate::app::state_file::read_regular_file(head)
            {
                let branch = branch_of(&text);
                entry.read_at = Instant::now();
                entry.branch = branch.clone();
                return branch;
            }
            let (head_path, branch) = resolve_branch(Path::new(cwd));
            entry.head_path = head_path;
            entry.read_at = Instant::now();
            entry.branch = branch.clone();
            return branch;
        }
        let (head_path, branch) = resolve_branch(Path::new(cwd));
        *cache = Some(CachedBranch {
            cwd: cwd.to_string(),
            head_path,
            read_at: Instant::now(),
            branch: branch.clone(),
        });
        branch
    })
}

/// Resolve the `HEAD` path and read its branch from the nearest repository at
/// or above `start`.
fn resolve_branch(start: &Path) -> (Option<PathBuf>, Option<String>) {
    let Some(head) = head_file(start) else {
        return (None, None);
    };
    // An unreadable `HEAD` names no branch, which hides the segment.
    let Ok(text) = crate::app::state_file::read_regular_file(&head) else {
        return (None, None);
    };
    (Some(head), branch_of(&text))
}

/// The `HEAD` file of the nearest repository at or above `start`.
///
/// A worktree or a submodule has a `.git` file naming the real git directory.
fn head_file(start: &Path) -> Option<PathBuf> {
    for dir in start.ancestors() {
        let dot_git = dir.join(".git");
        if dot_git.is_dir() {
            return Some(dot_git.join("HEAD"));
        }
        if dot_git.is_file() {
            let text = match crate::app::state_file::read_regular_file(&dot_git) {
                Ok(text) => text,
                Err(_) => return None,
            };
            let target = text.lines().find_map(|line| line.strip_prefix("gitdir:"))?.trim();
            let git_dir = Path::new(target);
            let git_dir = if git_dir.is_absolute() {
                git_dir.to_path_buf()
            } else {
                dir.join(git_dir)
            };
            return Some(git_dir.join("HEAD"));
        }
    }
    None
}

/// The branch a `HEAD` file names, or its short commit when it is detached.
fn branch_of(head: &str) -> Option<String> {
    let head = head.trim();
    if let Some(reference) = head.strip_prefix("ref:") {
        let reference = reference.trim();
        let name = reference.strip_prefix("refs/heads/").unwrap_or(reference);
        return (!name.is_empty()).then(|| name.to_string());
    }
    let commit: String = head.chars().take(SHORT_COMMIT).collect();
    (commit.len() == SHORT_COMMIT && commit.chars().all(|character| character.is_ascii_hexdigit())).then_some(commit)
}
