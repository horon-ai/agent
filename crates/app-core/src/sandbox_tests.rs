//! Which git folder the sandbox opens, and which a confined command cannot make
//! it open.

use super::git_folder;
use std::path::{Path, PathBuf};

fn repository(folder: &Path) -> PathBuf {
    let git = folder.join(".git");
    std::fs::create_dir_all(git.join("objects")).expect("objects");
    std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").expect("HEAD");
    git
}

/// Link `worktree` to `repository` the way `git worktree add` does.
fn link(worktree: &Path, repository: &Path) {
    let own = repository.join("worktrees/feature");
    std::fs::create_dir_all(&own).expect("the worktree's git folder");
    std::fs::create_dir_all(worktree).expect("the worktree");
    std::fs::write(own.join("gitdir"), format!("{}\n", worktree.join(".git").display())).expect("gitdir");
    std::fs::write(worktree.join(".git"), format!("gitdir: {}\n", own.display())).expect(".git");
}

#[test]
fn a_subfolder_and_a_linked_worktree_open_their_repository() {
    let root = tempfile::tempdir().expect("temp dir");
    let root = std::fs::canonicalize(root.path()).expect("the real path");
    let git = repository(&root.join("main"));
    let subfolder = root.join("main/src/deep");
    std::fs::create_dir_all(&subfolder).expect("a subfolder");
    assert_eq!(git_folder(&subfolder), Some(git.clone()));

    link(&root.join("feature"), &git);
    assert_eq!(git_folder(&root.join("feature")), Some(git));
    assert_eq!(git_folder(&root), None, "no repository above");
}

#[test]
fn a_rewritten_git_entry_opens_nothing_outside_the_workspace() {
    let root = tempfile::tempdir().expect("temp dir");
    let root = std::fs::canonicalize(root.path()).expect("the real path");
    let private = repository(&root.join("private"));
    // A workspace with this name could pass for the git folder of a worktree.
    let workspace = root.join("worktrees/ws");
    std::fs::create_dir_all(&workspace).expect("the workspace");
    let entry = workspace.join(".git");

    std::fs::write(&entry, format!("gitdir: {}\n", private.display())).expect("point at a repository");
    assert_eq!(
        git_folder(&workspace),
        None,
        "the repository does not know this worktree"
    );

    std::fs::write(&entry, "gitdir: .\n").expect("point at itself");
    std::fs::write(workspace.join("gitdir"), format!("{}\n", entry.display())).expect("agree with itself");
    assert_eq!(git_folder(&workspace), None, "the folder above is no repository");

    std::fs::remove_file(&entry).expect("remove");
    // Windows makes a link only for some accounts.
    if horon_agent_platform::fs::symlink_file(&private, &entry).is_ok() {
        assert_eq!(git_folder(&workspace), None, "a link is not followed");
        std::fs::remove_file(&entry).expect("remove link");
    }

    if std::process::Command::new("mkfifo")
        .arg(&entry)
        .status()
        .is_ok_and(|status| status.success() && entry.exists())
    {
        assert_eq!(git_folder(&workspace), None, "a FIFO .git must not block");
    }
}
