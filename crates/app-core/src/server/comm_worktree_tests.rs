#![cfg_attr(test, allow(clippy::await_holding_lock))]

use crate::server::comm_worktree::{self, IsoApply};
use std::path::Path;
struct ScratchRepo {
    _temp: tempfile::TempDir,
    path: String,
}

impl ScratchRepo {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap().join("project");
        std::fs::create_dir(&dir).unwrap();
        let path = dir.to_str().unwrap().to_string();
        git(&path, &["init", "-b", "main"]);
        git(&path, &["config", "user.name", "Worktree Test"]);
        git(&path, &["config", "user.email", "worktree-test@example.invalid"]);
        std::fs::write(Path::new(&path).join("shared.txt"), "one\ntwo\nthree\n").unwrap();
        git(&path, &["add", "shared.txt"]);
        git(&path, &["commit", "-m", "initial"]);
        Self { _temp: temp, path }
    }

    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(Path::new(&self.path).join(file)).unwrap()
    }

    fn write(&self, dir: &str, file: &str, content: &str) {
        std::fs::write(Path::new(dir).join(file), content).unwrap();
    }
}

fn git(dir: &str, args: &[&str]) {
    let output = std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn branch_exists(dir: &str, branch: &str) -> bool {
    std::process::Command::new("git")
        .current_dir(dir)
        .args(["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")])
        .status()
        .expect("git runs")
        .success()
}

#[tokio::test]
async fn swarm_worktree_two_children_apply() {
    let repo = ScratchRepo::new();
    let first = tokio::task::spawn_blocking({
        let path = repo.path.clone();
        move || {
            comm_worktree::prepare(
                &path,
                "session_first",
                comm_worktree::Isolation::Worktree,
                IsoApply::Apply,
            )
        }
    })
    .await
    .unwrap()
    .unwrap();
    let second = tokio::task::spawn_blocking({
        let path = repo.path.clone();
        move || {
            comm_worktree::prepare(
                &path,
                "session_second",
                comm_worktree::Isolation::Worktree,
                IsoApply::Apply,
            )
        }
    })
    .await
    .unwrap()
    .unwrap();
    assert_ne!(first.path, second.path);
    assert_ne!(first.branch, second.branch);

    repo.write(&first.path, "shared.txt", "ONE\ntwo\nthree\n");
    repo.write(&second.path, "shared.txt", "one\ntwo\nTHREE\n");

    let first_report = tokio::task::spawn_blocking(move || comm_worktree::finish(&first, "swarm: first"))
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(first_report, comm_worktree::WorktreeReport::Applied { .. }),
        "{first_report:?}"
    );
    let second_report = tokio::task::spawn_blocking(move || comm_worktree::finish(&second, "swarm: second"))
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(second_report, comm_worktree::WorktreeReport::Applied { .. }),
        "{second_report:?}"
    );

    assert_eq!(repo.read("shared.txt"), "ONE\ntwo\nTHREE\n");
    assert!(!branch_exists(&repo.path, "swarm/session_first"));
    assert!(!branch_exists(&repo.path, "swarm/session_second"));
    let status = std::process::Command::new("git")
        .current_dir(&repo.path)
        .args(["status", "--porcelain"])
        .output()
        .unwrap();
    assert!(status.stdout.is_empty(), "parent worktree must be clean");
}

#[tokio::test]
async fn swarm_worktree_conflict_is_kept() {
    let repo = ScratchRepo::new();
    let first = tokio::task::spawn_blocking({
        let path = repo.path.clone();
        move || {
            comm_worktree::prepare(
                &path,
                "session_conflict_a",
                comm_worktree::Isolation::Worktree,
                IsoApply::Apply,
            )
        }
    })
    .await
    .unwrap()
    .unwrap();
    let second = tokio::task::spawn_blocking({
        let path = repo.path.clone();
        move || {
            comm_worktree::prepare(
                &path,
                "session_conflict_b",
                comm_worktree::Isolation::Worktree,
                IsoApply::Apply,
            )
        }
    })
    .await
    .unwrap()
    .unwrap();

    repo.write(&first.path, "shared.txt", "one\nFIRST\nthree\n");
    repo.write(&second.path, "shared.txt", "one\nSECOND\nthree\n");

    let first_report = tokio::task::spawn_blocking(move || comm_worktree::finish(&first, "swarm: first"))
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(first_report, comm_worktree::WorktreeReport::Applied { .. }));

    let kept_path = second.path.clone();
    let conflict = tokio::task::spawn_blocking(move || comm_worktree::finish(&second, "swarm: second"))
        .await
        .unwrap()
        .unwrap();
    let comm_worktree::WorktreeReport::Conflict { files, message, .. } = &conflict else {
        panic!("expected a conflict, got {conflict:?}");
    };
    assert_eq!(files, &vec!["shared.txt".to_string()]);
    assert!(!message.is_empty());
    assert!(
        conflict.describe_with("Worktree isolation").contains(&kept_path),
        "the report must name the kept worktree: {}",
        conflict.describe_with("Worktree isolation")
    );
    assert_eq!(repo.read("shared.txt"), "one\nFIRST\nthree\n");
    assert!(Path::new(&kept_path).exists());
    assert_eq!(
        std::fs::read_to_string(Path::new(&kept_path).join("shared.txt")).unwrap(),
        "one\nSECOND\nthree\n"
    );
    assert!(branch_exists(&repo.path, "swarm/session_conflict_b"));
}

#[tokio::test]
async fn swarm_worktree_drop_refuses_dirty_worktree() {
    let repo = ScratchRepo::new();
    let child = tokio::task::spawn_blocking({
        let path = repo.path.clone();
        move || {
            comm_worktree::prepare(
                &path,
                "session_dirty",
                comm_worktree::Isolation::Worktree,
                IsoApply::Drop,
            )
        }
    })
    .await
    .unwrap()
    .unwrap();
    repo.write(&child.path, "shared.txt", "uncommitted\n");
    let path = child.path.clone();
    let report = tokio::task::spawn_blocking(move || comm_worktree::finish(&child, "swarm: dirty"))
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(report, comm_worktree::WorktreeReport::Dirty { .. }),
        "{report:?}"
    );
    assert!(Path::new(&path).exists());
    assert_eq!(
        std::fs::read_to_string(Path::new(&path).join("shared.txt")).unwrap(),
        "uncommitted\n"
    );
    assert_eq!(repo.read("shared.txt"), "one\ntwo\nthree\n");
}
