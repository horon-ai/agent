//! Blocking local Git worktree operations, re-exported from `horon-agent-base`.
//!
//! Creation checks out a new branch from the invoking worktree's HEAD, without
//! copying staged, unstaged, or untracked changes. Existing branches and paths
//! are never reused. Git must be available on PATH.

pub use horon_agent_base::git_worktree::{
    MergeOutcome, Worktree, commit_all, create, delete_branch, is_dirty, list, merge_branch, prune, remove,
};
