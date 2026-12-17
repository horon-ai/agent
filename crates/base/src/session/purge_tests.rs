//! Proof that a purge removes the whole session and only that session.

use super::{PurgeReport, is_store_session_id, purge_session_state};
use crate::storage;

/// A sandboxed `HORON_HOME`, so a test never touches the real store.
struct Sandbox {
    _dir: tempfile::TempDir,
    _guard: std::sync::MutexGuard<'static, ()>,
    previous: Option<std::ffi::OsString>,
}

impl Sandbox {
    fn new() -> Self {
        let guard = storage::lock_test_env();
        let dir = tempfile::tempdir().expect("sandbox home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", dir.path());
        Self {
            _dir: dir,
            _guard: guard,
            previous,
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(previous) => crate::env::set_var("HORON_HOME", previous),
            None => crate::env::remove_var("HORON_HOME"),
        }
    }
}

/// Every file keyed by `session_id` the purge is expected to collect.
fn seed(session_id: &str) -> Vec<std::path::PathBuf> {
    let home = storage::horon_agent_dir().expect("home");
    crate::storage::create_store_dir(&home.join("sessions"), true).expect("store root");
    let mut seeded = Vec::new();
    let files = [
        format!("todos/{session_id}.json"),
        format!("todos/{session_id}-goals.json"),
        format!("todos/{session_id}-plan.json"),
        format!("todos/{session_id}-gate-observations.json"),
        format!("todos/{session_id}-review-state.json"),
        format!("goals/sessions/{session_id}.json"),
        format!("pending-soft-interrupts/{session_id}.json"),
        format!("session_leases/{session_id}.json"),
        format!("active_pids/{session_id}"),
        format!("streaming_pids/{session_id}"),
        format!("internal_pids/{session_id}"),
        format!("context-notes/{session_id}.md"),
        format!("context-notes/{session_id}.bak"),
        format!("spawn-context/{session_id}.md"),
        format!("spawn-context/{session_id}.bak"),
        format!("failover-budget/{session_id}.json"),
        format!("sessions/edit-stats/{session_id}.json"),
        format!("sessions/edit-stats/{session_id}.lock"),
        format!("sessions/.catalog.dirty/{session_id}"),
        "managed-skills/keep.md".to_string(),
    ];
    for relative in files {
        let path = home.join(&relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        std::fs::write(&path, b"state\n").expect("file");
        if !relative.starts_with("managed-skills") {
            seeded.push(path);
        }
    }
    let journal = home.join("durable-runtime").join(session_id);
    std::fs::create_dir_all(&journal).expect("journal dir");
    std::fs::write(journal.join("journal.jsonl"), b"{}\n").expect("journal");
    seeded.push(journal);
    seeded
}

#[test]
fn a_purge_removes_every_file_keyed_by_the_session() {
    let _sandbox = Sandbox::new();
    let session_id = "purge-exhaustive-1";
    let seeded = seed(session_id);
    assert!(!seeded.is_empty());

    let report: PurgeReport = purge_session_state(session_id).expect("purge");

    assert_eq!(
        report.removed_count(),
        seeded.len(),
        "every seeded path is reported removed: {:?}",
        report.removed
    );
    for path in &seeded {
        assert!(!path.exists(), "{} survived the purge", path.display());
    }
    assert!(
        storage::horon_agent_dir()
            .expect("home")
            .join("managed-skills/keep.md")
            .is_file(),
        "process-wide state is not a session's to delete"
    );
}

#[test]
fn a_second_purge_removes_nothing_and_succeeds() {
    let _sandbox = Sandbox::new();
    let session_id = "purge-idempotent-1";
    seed(session_id);
    purge_session_state(session_id).expect("first purge");

    let second = purge_session_state(session_id).expect("second purge");
    assert_eq!(
        second.removed_count(),
        0,
        "nothing left to remove: {:?}",
        second.removed
    );
}

#[test]
fn a_purge_leaves_another_session_alone() {
    let _sandbox = Sandbox::new();
    let doomed = "purge-target-2";
    let kept = "purge-bystander-2";
    seed(doomed);
    let survivors = seed(kept);

    purge_session_state(doomed).expect("purge");

    for path in &survivors {
        assert!(path.exists(), "{} belongs to another session", path.display());
    }
}

#[test]
fn only_a_store_id_counts_as_a_session_id() {
    // The CLI resolves a delete target with this, so it decides both what may
    // be deleted and what may reach the filesystem. It must accept the ids the
    // store writes and refuse every spelling that could name a path.
    for id in [
        "session_penguin_1794517814917_cfb64a732f642b3a",
        "purge-exhaustive-1",
        "A1",
    ] {
        assert!(is_store_session_id(id), "{id:?} is a store id");
    }
    for id in ["", "..", "a/b", ".hidden", "a b", "session/x"] {
        assert!(!is_store_session_id(id), "{id:?} must not be deletable");
    }
}

#[test]
fn an_unsafe_session_id_is_refused_before_any_path_is_built() {
    let _sandbox = Sandbox::new();
    for id in ["", "..", "a/b", ".hidden"] {
        assert!(
            purge_session_state(id).is_err(),
            "{id:?} must not reach a filesystem call"
        );
    }
}

fn acquire_writer(
    id: &str,
) -> Result<horon_agent_session_store::BlockingWriter, horon_agent_session_store::StoreError> {
    horon_agent_session_store::BlockingWriter::lock_for_exchange(
        super::store_paths().expect("paths"),
        horon_agent_session_store::SessionId::parse(id).expect("id"),
        (Box::new(|_| Ok(())), Default::default()),
    )
}

#[test]
fn live_writer_prevents_purge_before_originals_or_sidecars_change() {
    let _sandbox = Sandbox::new();
    let id = "active-test-writer";
    let writer = acquire_writer(id).expect("writer");
    // This also covers the first-write window: the writer has not yet
    // published events.jsonl, but still owns the session.
    let seeded = seed(id);
    let error = purge_session_state(id).expect_err("writer must refuse purge");
    assert_eq!(
        error
            .downcast_ref::<horon_agent_session_store::StoreError>()
            .expect("store error")
            .code,
        horon_agent_session_store::StoreErrorCode::Busy
    );
    assert!(seeded.iter().all(|path| path.exists()));

    let paths = super::store_paths().expect("paths");
    let events = paths.root().join(id).join("events.jsonl");
    let backup = paths.root().join(format!("{id}.bak"));
    std::fs::write(&events, "unfinished original").expect("canonical log");
    std::fs::write(&backup, "previous snapshot").expect("backup snapshot");
    assert!(purge_session_state(id).is_err(), "published original is still owned");
    assert_eq!(
        std::fs::read_to_string(&events).expect("owned log"),
        "unfinished original"
    );
    assert_eq!(
        std::fs::read_to_string(&backup).expect("owned backup"),
        "previous snapshot"
    );
    drop(writer);
    assert_eq!(
        purge_session_state(id).expect("finished writer").removed_count(),
        seeded.len() + 2
    );
    assert!(!events.exists() && !backup.exists());
}

#[test]
fn purge_holds_the_same_lock_through_extra_cleanup_and_leaves_no_listing() {
    let _sandbox = Sandbox::new();
    let id = "snapshot-delete-with-sidecars";
    let paths = super::store_paths().expect("paths");
    let session = paths.root().join(id);
    let snapshot = paths.root().join(format!("{id}.json"));
    crate::storage::create_store_dir(paths.root(), true).expect("root");
    std::fs::write(&snapshot, "snapshot").expect("snapshot without session directory");
    // A directory can legally have the same spelling as a snapshot backup.
    let other = paths.root().join(format!("{id}.bak"));
    crate::storage::create_store_dir(&other, true).expect("other directory");
    let kept = other.join("keep");
    std::fs::write(&kept, "other session").expect("other session data");
    let extra = paths.root().join(".extra-test");
    std::fs::write(&extra, "sidecar").expect("extra state");

    let report = super::purge_session_state_with(id, || {
        assert!(!snapshot.exists());
        let error = acquire_writer(id).err().expect("lock survives original removal");
        assert_eq!(error.code, horon_agent_session_store::StoreErrorCode::Busy);
        std::fs::remove_file(&extra)?;
        Ok(vec![extra.clone()])
    })
    .expect("purge");
    // macOS can spell the same temp root as /var or /private/var.
    // The parent still exists, so resolve it without following a removed file.
    let normalized = |path: &std::path::Path| {
        path.parent()
            .expect("removed file parent")
            .canonicalize()
            .expect("existing store root")
            .join(path.file_name().expect("removed file name"))
    };
    assert_eq!(
        report.removed.iter().map(|path| normalized(path)).collect::<Vec<_>>(),
        [normalized(&snapshot), normalized(&extra)]
    );
    assert_eq!(std::fs::read_to_string(kept).expect("other file"), "other session");
    let lock = session.join(".writer.lock");
    assert!(lock.is_file());
    let existing_handle = std::fs::File::options()
        .read(true)
        .write(true)
        .open(&lock)
        .expect("lock");
    assert_eq!(purge_session_state(id).expect("repeat purge").removed_count(), 0);
    // The open handle still guards the path now. If a purge had unlinked and
    // recreated it, this handle would guard an obsolete file on Unix.
    existing_handle.try_lock().expect("acquire retained original lock");
    let error = acquire_writer(id).err().expect("same lock at original path");
    assert_eq!(error.code, horon_agent_session_store::StoreErrorCode::Busy);
    drop(existing_handle);
    let rows = horon_agent_session_store::catalog::list(&paths, Default::default()).expect("listing");
    assert!(rows.is_empty(), "maintenance-only directories are not sessions");
}
