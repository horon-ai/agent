use super::*;
use std::collections::HashMap;
use std::sync::LazyLock;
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
