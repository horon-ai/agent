//! Proof that a purge removes the whole session and only that session.

use super::purge_session_state;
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
        format!("plan-mode/{session_id}.json"),
        format!("plan-mode/{session_id}.bak"),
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
