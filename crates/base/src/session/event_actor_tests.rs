use super::super::event_pool::{Derived, Pause, WORKER_IDLE};
use super::*;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

const AT_ONCE: Pause = Pause {
    delay: Duration::ZERO,
    lapses: false,
};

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

/// Between two turns no thread waits for a session, which keeps its lock and
/// goes on where it was.
#[test]
fn a_session_outlives_the_thread_that_wrote_for_it() -> Result<()> {
    let root = tempfile::tempdir()?;
    let paths = store::SessionPaths::new(root.path().join("sessions"));
    let id = store::SessionId::parse("session_pool_idle")?;
    let writer = Writer::open(paths.clone(), id.clone())?;
    let thread = || writer.call(|_| Ok(std::thread::current().id()));
    let first = thread()?;
    // Other tests share the workers and may keep this one busy for a while.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        std::thread::sleep(WORKER_IDLE * 3);
        let owned = store::BlockingWriter::open(paths.clone(), id.clone());
        assert_eq!(owned.err().map(|error| error.code), Some(store::StoreErrorCode::Busy));
        if thread()? != first {
            return Ok(());
        }
        assert!(std::time::Instant::now() < deadline, "the idle thread did not end");
    }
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
        writer.defer(Derived::Store, AT_ONCE, move |_| {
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
    for (id, lapses, expected) in [("session_pool_close", false, 1), ("session_pool_short", true, 0)] {
        let (_root, writer) = pool_writer(id)?;
        let (ran, written) = mpsc::channel();
        let pause = Pause {
            delay: Duration::from_secs(3600),
            lapses,
        };
        writer.defer(Derived::Store, pause, move |_| {
            let _ = ran.send(());
        })?;
        drop(writer);
        assert_eq!(written.try_iter().count(), expected, "{id}");
    }
    Ok(())
}

#[test]
fn a_commit_answered_ahead_is_confirmed_before_the_next_job() -> Result<()> {
    let (_root, writer) = pool_writer("session_pool_ahead")?;
    let (release, held) = mpsc::channel::<()>();
    let (note, order) = mpsc::channel();
    let confirmed = note.clone();
    // The answer comes although the confirmation still waits.
    writer.call_ahead(
        |_| Ok(()),
        Box::new(move |_| {
            held.recv()?;
            confirmed.send("confirmed")?;
            Ok(())
        }),
    )?;
    writer.enqueue_job(move |_| {
        let _ = note.send("next job");
    })?;
    release.send(())?;
    writer.call(|_| Ok(()))?;
    assert_eq!(order.try_iter().collect::<Vec<_>>(), ["confirmed", "next job"]);
    Ok(())
}

/// A confirmation that fails its first `failures` tries, and the count of them.
fn failing(failures: usize) -> (Confirm, Arc<AtomicUsize>) {
    let tries = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&tries);
    let confirm = move |_: &mut store::BlockingWriter| {
        anyhow::ensure!(counted.fetch_add(1, Ordering::SeqCst) >= failures, "the disk is full");
        Ok(())
    };
    (Box::new(confirm), tries)
}

#[test]
fn no_commit_is_answered_on_top_of_one_that_is_not_durable() -> Result<()> {
    let (_root, writer) = pool_writer("session_pool_owed")?;
    let (confirm, tries) = failing(2);
    writer.call_ahead(|_| Ok(()), confirm)?;
    let refused = writer.call(|_| Ok(())).expect_err("the earlier commit is in the way");
    assert!(format!("{refused:#}").contains("the disk is full"), "{refused:#}");
    writer.call(|_| Ok(()))?;
    writer.call(|_| Ok(()))?;
    assert_eq!(
        tries.load(Ordering::SeqCst),
        3,
        "it is tried until it succeeds, and not again"
    );
    Ok(())
}

#[test]
fn a_closing_session_tries_a_failed_confirmation_once_more() -> Result<()> {
    let (_root, writer) = pool_writer("session_pool_owed_close")?;
    let (confirm, tries) = failing(1);
    writer.call_ahead(|_| Ok(()), confirm)?;
    drop(writer);
    assert_eq!(tries.load(Ordering::SeqCst), 2);
    Ok(())
}

#[test]
fn a_panic_while_writing_derived_files_closes_only_that_session() -> Result<()> {
    let (root, writer) = pool_writer("session_pool_panic")?;
    writer.defer(Derived::Store, AT_ONCE, |_| panic!("derived files"))?;
    crate::session::settle_derived_files();
    assert!(writer.call(|_| Ok(())).is_err(), "the panicked session is closed");
    drop(writer);
    // Its lock was released, so the session opens again and commits.
    let paths = store::SessionPaths::new(root.path().join("sessions"));
    Writer::open(paths, store::SessionId::parse("session_pool_panic")?)?.call(|_| Ok(()))?;
    Ok(())
}
