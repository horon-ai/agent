use super::super::event_pool::Derived;
use super::*;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;
// The pool keeps a `BlockingWriter` in a worker-owned map instead of a stack
// owned by a thread spawned for one session; `Send` is what allows the move.
const _: fn() = || {
    fn assert_send<T: Send>() {}
    assert_send::<store::BlockingWriter>();
};

#[derive(Debug)]
enum ReopenEvent {
    Waiting,
}

static WAITERS: LazyLock<Mutex<HashMap<Key, mpsc::Sender<ReopenEvent>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) fn note_drop_started(writer: &mut Writer) {
    if let Ok(observer) = writer.drop_started.get_mut()
        && let Some(observer) = observer.take()
    {
        let _ = observer.send(());
    }
}

pub(super) fn note_waiting(key: &Key) {
    let observer = WAITERS.lock().expect("wait observer registry").remove(key);
    if let Some(observer) = observer {
        let _ = observer.send(ReopenEvent::Waiting);
    }
}

#[test]
fn pool_drop_drains_queued_jobs_before_releasing_lock() -> Result<()> {
    let root = tempfile::tempdir()?;
    let paths = store::SessionPaths::new(root.path().join("sessions"));
    let id = store::SessionId::parse("session_pool_drain")?;
    let writer = Writer::open(paths.clone(), id.clone())?;
    const JOBS: usize = 8;
    let (ran, ran_rx) = mpsc::channel();
    for index in 0..JOBS {
        let ran = ran.clone();
        writer.enqueue_job(move |_| {
            let _ = ran.send(index);
        })?;
    }
    drop(writer);
    let observed: Vec<usize> = std::iter::from_fn(|| ran_rx.try_recv().ok()).collect();
    assert_eq!(observed, (0..JOBS).collect::<Vec<_>>(), "drop drains every queued job");
    // The file lock is free as soon as drop returns.
    let reopened = Writer::open(paths, id)?;
    reopened.call(|_| Ok(()))?;
    Ok(())
}

fn pool_writer(id: &str) -> Result<(tempfile::TempDir, Arc<Writer>)> {
    let root = tempfile::tempdir()?;
    let paths = store::SessionPaths::new(root.path().join("sessions"));
    let writer = Writer::open(paths, store::SessionId::parse(id)?)?;
    Ok((root, writer))
}

#[test]
fn derived_files_wait_for_queued_commits_and_are_written_once() -> Result<()> {
    let (_root, writer) = pool_writer("session_pool_deferred")?;
    let (ran, order) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    writer.enqueue_job(move |_| {
        let _ = held.recv();
    })?;
    for commit in 0..3 {
        let committed = ran.clone();
        writer.enqueue_job(move |_| {
            let _ = committed.send(format!("commit {commit}"));
        })?;
        let written = ran.clone();
        writer.defer(Derived::Store, Duration::ZERO, move |_| {
            let _ = written.send(format!("files of {commit}"));
        })?;
    }
    release.send(())?;
    crate::session::settle_derived_files();
    assert_eq!(
        order.try_iter().collect::<Vec<_>>(),
        ["commit 0", "commit 1", "commit 2", "files of 2"]
    );
    Ok(())
}

#[test]
fn a_closing_session_writes_its_files_and_a_short_run_leaves_them() -> Result<()> {
    for (id, delay, expected) in [
        ("session_pool_close", Duration::ZERO, 1),
        ("session_pool_short", Duration::from_secs(3600), 0),
    ] {
        let (_root, writer) = pool_writer(id)?;
        let (ran, written) = mpsc::channel();
        writer.defer(Derived::Store, delay, move |_| {
            let _ = ran.send(());
        })?;
        drop(writer);
        assert_eq!(written.try_iter().count(), expected, "{id}");
    }
    Ok(())
}

#[test]
fn a_panic_while_writing_derived_files_closes_only_that_session() -> Result<()> {
    let (root, writer) = pool_writer("session_pool_panic")?;
    writer.defer(Derived::Store, Duration::ZERO, |_| panic!("derived files"))?;
    crate::session::settle_derived_files();
    assert!(writer.call(|_| Ok(())).is_err(), "the panicked session is closed");
    drop(writer);
    // Its lock was released, so the session opens again and commits.
    let paths = store::SessionPaths::new(root.path().join("sessions"));
    Writer::open(paths, store::SessionId::parse("session_pool_panic")?)?.call(|_| Ok(()))?;
    Ok(())
}
