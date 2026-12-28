use super::*;

/// A project on two machines that both edited it after the move.
struct Project {
    _root: tempfile::TempDir,
    here: PathBuf,
    far: PathBuf,
    base: String,
}

fn commit_all(dir: &Path, message: &str) {
    git(dir, &["add", "-A"]).expect("add");
    let args = ["-c", "user.name=q", "-c", "user.email=q@q", "commit", "-qm", message];
    git(dir, &args).expect("commit");
}

impl Project {
    fn moved() -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        let (here, far, stage) = (
            root.path().join("here"),
            root.path().join("far"),
            root.path().join("out"),
        );
        std::fs::create_dir_all(&here).expect("project");
        std::fs::create_dir_all(&stage).expect("stage");
        git(&here, &["init", "-q", "-b", "main"]).expect("init");
        std::fs::write(here.join("a.txt"), "1\n2\n3\n4\n5\n").expect("file");
        std::fs::write(here.join("한글 이름.txt"), "1\n").expect("file");
        commit_all(&here, "first");
        let mut repo = snapshot_repo(&here, "s", &stage).expect("snapshot").expect("a repo");
        repo.root = far.to_string_lossy().into_owned();
        restore_repo(&repo, &stage.join("repo.bundle"), &stage.join("ignored.tar"), "s").expect("restore");
        Self {
            _root: root,
            here,
            far,
            base: repo.snapshot,
        }
    }

    fn come_back(&self) -> MergeOutcome {
        let stage = tempfile::tempdir().expect("tempdir");
        let far = snapshot_repo(&self.far, "s", stage.path())
            .expect("snapshot")
            .expect("a repo");
        let bundle = stage.path().join("repo.bundle");
        merge_back(&self.here, "s", &far, &bundle, Some(&self.base), false).expect("merge")
    }
}

#[test]
fn work_of_both_machines_is_merged_when_a_session_comes_back() {
    let project = Project::moved();
    assert!(matches!(project.come_back(), MergeOutcome::Unchanged));

    std::fs::write(project.far.join("a.txt"), "1\n2\n3\n4\nfar\n").expect("edit");
    std::fs::write(project.far.join("new.txt"), "far\n").expect("edit");
    std::fs::write(project.here.join("a.txt"), "here\n2\n3\n4\n5\n").expect("edit");
    assert!(matches!(project.come_back(), MergeOutcome::Applied { .. }));
    let read = |name: &str| std::fs::read_to_string(project.here.join(name)).expect("file");
    assert_eq!(read("a.txt"), "here\n2\n3\n4\nfar\n");
    assert_eq!(read("new.txt"), "far\n");
}

#[test]
fn a_conflict_names_the_files_and_leaves_them_alone() {
    let project = Project::moved();
    std::fs::write(project.far.join("한글 이름.txt"), "far\n").expect("edit");
    std::fs::write(project.here.join("한글 이름.txt"), "here\n").expect("edit");
    let MergeOutcome::Conflicts { files, .. } = project.come_back() else {
        panic!("both machines changed one line");
    };
    assert_eq!(files, ["한글 이름.txt"]);
    assert_eq!(
        std::fs::read_to_string(project.here.join("한글 이름.txt")).expect("file"),
        "here\n"
    );
}
