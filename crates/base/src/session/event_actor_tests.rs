use super::super::event_pool::{FILES_LIMIT, WORKER_IDLE};
use super::*;
use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;
use std::sync::{LazyLock, RwLock, RwLockReadGuard};

const AT_ONCE: Pause = Pause {
    delay: Duration::ZERO,
    limit: FILES_LIMIT,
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

/// Held by a test while it looks at what the pool has not done yet. The tests
/// share its workers, and settling them does the work of every session.
pub(in crate::session) static UNSETTLED: RwLock<()> = RwLock::new(());

fn unsettled() -> RwLockReadGuard<'static, ()> {
    UNSETTLED.read().unwrap_or_else(PoisonError::into_inner)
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

/// Longer than any test runs.
const NEVER: Duration = Duration::from_secs(3600);

/// A confirmation that comes only when something asks for it.
const UNSHARED: Pause = Pause {
    delay: NEVER,
    limit: Duration::ZERO,
    lapses: false,
};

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
    let _pool = unsettled();
    for (id, lapses, expected) in [("session_pool_close", false, 1), ("session_pool_short", true, 0)] {
        let (_root, writer) = pool_writer(id)?;
        let (ran, written) = mpsc::channel();
        let pause = Pause {
            delay: NEVER,
            limit: FILES_LIMIT,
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

fn state(confirm: impl Fn(&mut store::BlockingWriter) -> Result<()> + Send + 'static) -> (Publishes, Confirm) {
    (Publishes::State, Box::new(confirm))
}

/// A step that reports `name` once it runs.
fn noted(order: &mpsc::Sender<String>, name: &str) -> impl Fn(&mut store::BlockingWriter) -> Result<()> + Send + use<> {
    let (order, name) = (order.clone(), name.to_owned());
    move |_| Ok(order.send(name.clone())?)
}

#[test]
fn a_commit_that_waits_confirms_the_ones_answered_ahead_of_it() -> Result<()> {
    let _pool = unsettled();
    let (_root, writer) = pool_writer("session_pool_shared")?;
    let (note, order) = mpsc::channel();
    for (commit, publishes) in [
        ("first", Publishes::State),
        ("second", Publishes::Row),
        ("third", Publishes::State),
    ] {
        writer.commit_ahead(
            noted(&note, commit),
            (publishes, Box::new(noted(&note, &format!("{commit} kept")))),
            UNSHARED,
        )?;
    }
    assert_eq!(
        order.try_iter().collect::<Vec<_>>(),
        ["first", "second", "third"],
        "all are answered before the disk has them"
    );
    writer.commit(noted(&note, "fourth"), Box::new(noted(&note, "fourth kept")))?;
    // One flush after the last record covers all four. The state of the fourth
    // stands for that of the others, and what the second one publishes besides
    // comes before it.
    assert_eq!(
        order.try_iter().collect::<Vec<_>>(),
        ["fourth", "second kept", "fourth kept"]
    );
    Ok(())
}

#[test]
fn a_confirmation_stays_owed_when_the_one_that_replaces_it_fails() -> Result<()> {
    let _pool = unsettled();
    let (_root, writer) = pool_writer("session_pool_replaced")?;
    let (note, order) = mpsc::channel();
    writer.commit_ahead(|_| Ok(()), state(noted(&note, "ahead")), UNSHARED)?;
    let (refusing, _) = failing(1);
    writer
        .commit(|_| Ok(()), refusing)
        .map(drop)
        .expect_err("the disk refused it");
    assert!(order.try_recv().is_err(), "nothing confirmed the first one yet");
    writer.commit_ahead(|_| Ok(()), state(noted(&note, "after")), UNSHARED)?;
    assert_eq!(order.try_iter().collect::<Vec<_>>(), ["ahead"]);
    Ok(())
}

#[test]
fn later_commits_postpone_a_confirmation_only_so_far() -> Result<()> {
    let (_root, writer) = pool_writer("session_pool_unasked")?;
    let (note, order) = mpsc::channel();
    let soon = Pause {
        delay: Duration::from_millis(20),
        ..UNSHARED
    };
    writer.commit_ahead(|_| Ok(()), (Publishes::Row, Box::new(noted(&note, "first"))), soon)?;
    writer.commit_ahead(|_| Ok(()), state(noted(&note, "second")), UNSHARED)?;
    // Nobody asks for it, and it comes.
    for expected in ["first", "second"] {
        assert_eq!(order.recv_timeout(Duration::from_secs(60))?, expected);
    }
    Ok(())
}

#[test]
fn a_confirmed_commit_does_not_hurry_the_next_one() -> Result<()> {
    let _pool = unsettled();
    let (note, order) = mpsc::channel();
    let mut delay = Duration::from_millis(500);
    loop {
        let (_root, writer) = pool_writer("session_pool_clock")?;
        let started = std::time::Instant::now();
        let soon = Pause { delay, ..UNSHARED };
        writer.commit_ahead(|_| Ok(()), state(noted(&note, "first")), soon)?;
        writer.commit(|_| Ok(()), Box::new(noted(&note, "durable")))?;
        writer.commit_ahead(|_| Ok(()), state(noted(&note, "next")), UNSHARED)?;
        let (reached, held) = mpsc::channel();
        writer.enqueue_job(move |_| {
            let _ = reached.send(std::time::Instant::now());
        })?;
        // The worker holds the last wait from here on. On a disk so busy that the
        // first one ran out before that, the try shows nothing.
        if held.recv()? < started + delay {
            assert_eq!(order.recv()?, "durable");
            assert_eq!(
                order.recv_timeout(delay * 2),
                Err(mpsc::RecvTimeoutError::Timeout),
                "the wait of the first one is over"
            );
            return Ok(());
        }
        drop(writer);
        order.try_iter().for_each(drop);
        delay *= 2;
    }
}

#[test]
fn derived_files_follow_the_confirmation_of_their_commit() -> Result<()> {
    let (_root, writer) = pool_writer("session_pool_files_after")?;
    let (note, order) = mpsc::channel();
    writer.commit_ahead(|_| Ok(()), state(noted(&note, "kept")), UNSHARED)?;
    let written = note.clone();
    writer.defer(Derived::Store, AT_ONCE, move |_| {
        let _ = written.send("files".to_owned());
    })?;
    for expected in ["kept", "files"] {
        assert_eq!(order.recv_timeout(Duration::from_secs(60))?, expected);
    }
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
fn no_commit_is_answered_on_top_of_one_the_disk_refused() -> Result<()> {
    let _pool = unsettled();
    let (_root, writer) = pool_writer("session_pool_owed")?;
    let (confirm, tries) = failing(3);
    writer.commit_ahead(|_| Ok(()), (Publishes::State, confirm), UNSHARED)?;
    let kept = || -> Confirm { Box::new(|_| Ok(())) };
    let refused = [
        writer.call(|_| Ok(())),
        // It has failed now, so not even a commit that would not wait passes it.
        writer.commit(|_| Ok(()), kept()).map(drop),
        writer
            .commit_ahead(|_| Ok(()), (Publishes::State, kept()), UNSHARED)
            .map(drop),
    ];
    for refused in refused {
        let refused = refused.expect_err("the earlier commit is in the way");
        assert!(format!("{refused:#}").contains("the disk is full"), "{refused:#}");
    }
    writer.commit_ahead(|_| Ok(()), (Publishes::State, kept()), UNSHARED)?;
    writer.call(|_| Ok(()))?;
    assert_eq!(
        tries.load(Ordering::SeqCst),
        4,
        "it is tried until it succeeds, and not again"
    );
    Ok(())
}

#[test]
fn a_closing_session_tries_a_failed_confirmation_once_more() -> Result<()> {
    let _pool = unsettled();
    let (_root, writer) = pool_writer("session_pool_owed_close")?;
    let (confirm, tries) = failing(1);
    writer.commit_ahead(|_| Ok(()), (Publishes::State, confirm), UNSHARED)?;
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
