use super::*;
use std::fs;

const COMMIT: &str = "1f0c0a8e5f2f4f6b8d3a7c9e0b1d2f3a4b5c6d7e";

fn write(path: PathBuf, text: &str) {
    fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
    fs::write(path, text).expect("file");
}

fn folder() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("temp folder");
    let root = dir.path().canonicalize().expect("canonical");
    (dir, root)
}

fn state(dir: &Path) -> (String, Option<String>, Option<String>) {
    let state = git_state_for_dir(dir).expect("a repository");
    assert_eq!(state.dirty, None, "nothing walked the tree");
    (state.root, state.branch, state.head)
}

#[test]
fn a_subfolder_reads_the_branch_its_repository_is_on() {
    let (_dir, root) = folder();
    write(root.join(".git/HEAD"), "ref: refs/heads/feat/one\n");
    write(root.join(".git/refs/heads/feat/one"), &format!("{COMMIT}\n"));
    fs::create_dir_all(root.join("src/deep")).expect("subfolder");
    assert_eq!(
        state(&root.join("src/deep")),
        (
            root.display().to_string(),
            Some("feat/one".to_string()),
            Some(COMMIT.to_string())
        )
    );
}

#[test]
fn a_linked_worktree_finds_its_branch_in_the_repository_it_belongs_to() {
    let (_dir, root) = folder();
    let main = root.join("main/.git");
    write(
        main.join("packed-refs"),
        &format!("# pack-refs with: peeled fully-peeled sorted\n{COMMIT} refs/heads/side\n"),
    );
    write(main.join("worktrees/side/HEAD"), "ref: refs/heads/side\n");
    write(main.join("worktrees/side/commondir"), "../..\n");
    let side = root.join("side");
    write(
        side.join(".git"),
        &format!("gitdir: {}\n", main.join("worktrees/side").display()),
    );
    assert_eq!(
        state(&side),
        (
            side.display().to_string(),
            Some("side".to_string()),
            Some(COMMIT.to_string())
        )
    );
}

#[test]
fn a_detached_head_names_its_commit_and_nothing_else_is_taken_for_one() {
    let (_dir, root) = folder();
    write(root.join(".git/HEAD"), &format!("{COMMIT}\n"));
    assert_eq!(state(&root).1.as_deref(), Some("HEAD"));
    assert_eq!(state(&root).2.as_deref(), Some(COMMIT));
    // A repository can come from anyone, and so can what its HEAD points at.
    write(root.join("secret"), "do not record this");
    write(root.join(".git/HEAD"), "ref: ../secret\n");
    assert_eq!(state(&root).2, None);
}

#[test]
fn a_branch_without_a_commit_has_none_and_a_plain_folder_has_no_state() {
    let (_dir, root) = folder();
    assert!(git_state_for_dir(&root).is_none());
    write(root.join(".git/HEAD"), "ref: refs/heads/main\n");
    assert_eq!(state(&root).1.as_deref(), Some("main"));
    assert_eq!(state(&root).2, None);
}

#[test]
fn fifo_git_metadata_files_are_skipped_without_blocking() {
    let (_dir, root) = folder();
    let git_dir = root.join(".git");
    fs::create_dir_all(&git_dir).expect("git dir");
    let head = git_dir.join("HEAD");
    if std::process::Command::new("mkfifo")
        .arg(&head)
        .status()
        .is_ok_and(|status| status.success() && head.exists())
    {
        assert!(git_state_for_dir(&root).is_none());
    }
}
