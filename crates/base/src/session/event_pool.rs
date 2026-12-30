//! Bounded pool of session writer threads.
//!
//! A session used to own one `session-events` thread so that its commits were
//! serialized and its `BlockingWriter` (and the file lock inside it) lived on a
//! single stack. The pool keeps both properties without one thread per session:
//! a session is assigned to a worker by the hash of its registry key, the worker
//! runs that session's jobs in submission order, and the `BlockingWriter` lives
//! in the worker's session map, so the file lock is released exactly when the
//! map entry is dropped.
//!
//! Two properties of the old per-session thread are load-bearing and preserved:
//!
//! * a job panic closes only the session whose job panicked. The worker catches
//!   the unwind, drops that one map entry (releasing its lock) and keeps serving
//!   its other sessions.
//! * a `Writer` drop drains the jobs already queued ahead of it before its
//!   `BlockingWriter` is released. `Close` is queued behind them and acked after
//!   the entry is gone, which is what the old thread `join()` provided.
//!
//! A worker has a thread only while there is work. The sessions stay with the
//! worker, so the thread can end between two commits and the next one starts
//! another, which finds every writer and its lock where the last thread left them.
//! An idle thread is not free: it keeps its stack and what the allocator set
//! aside for it, several times what the session it last served holds.
//!
//! A commit that may be answered before the disk has it leaves its confirmation
//! as a deferred job too, some milliseconds away, so the commits of one step
//! share one flush and none of them waits for it.
//!
//! Derived files are not part of a commit. A commit leaves them as a deferred
//! job, and the worker runs it once no commit is waiting, so a turn never waits
//! for a file that can be rebuilt and a burst of commits writes it once.

use super::event_actor::WriterSlotLease;
use horon_agent_session_store as store;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
use std::time::{Duration, Instant};

/// One registry key per session directory, shared with the actor registry.
pub(super) type Key = std::path::PathBuf;

/// One unit of commit I/O. The reply rendezvous lives inside the closure, so a
/// job that panics drops its reply and the waiting caller sees a lost reply.
pub(super) type Job = Box<dyn FnOnce(&mut store::BlockingWriter) + Send>;

/// Opening a writer performs filesystem work, so it runs on the worker too.
pub(super) type OpenAttempt = Box<dyn FnOnce() -> std::result::Result<store::BlockingWriter, store::StoreError> + Send>;

/// Lowest worker count: even a single-core machine keeps a commit from blocking
/// an unrelated session's commit on a second thread.
const MIN_WORKERS: usize = 2;
/// Highest worker count: commits are fsync-bound, and more than four concurrent
/// writers only adds lock and stack pressure without shortening the wall time.
const MAX_WORKERS: usize = 4;

/// Thread name of every pool worker.
const WORKER_NAME: &str = "session-writer";

/// How long a worker's thread waits for another command before it ends. Longer
/// than the gaps between the commits of a step, shorter than the wait after
/// which the server returns freed memory.
pub(super) const WORKER_IDLE: Duration = Duration::from_millis(100);

/// How long waiting commits may hold back derived files.
///
/// Without them a session is read from its whole log, so a worker that never
/// runs out of commits still publishes.
pub(super) const FILES_LIMIT: Duration = Duration::from_secs(1);

/// What a deferred job does. A newer job for the same work replaces the older
/// one, whose result it includes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Later {
    /// Confirms the commits that were answered ahead.
    Confirmation,
    Files(Derived),
}

/// Which derived files a deferred job writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Derived {
    /// The store's checkpoint, index, summary and listing row.
    Store,
    /// The session facade's own record.
    Facade,
}

/// When a deferred job runs.
#[derive(Clone, Copy, Debug)]
pub(super) struct Pause {
    /// How long it waits for a newer one before it runs.
    pub delay: Duration,
    /// How much longer newer ones and waiting commits may hold it back.
    pub limit: Duration,
    /// Whether a session that closes first drops the job. The next reader then
    /// rebuilds the files, as it would after a crash.
    pub lapses: bool,
}

/// Work a commit leaves behind for its worker's next idle moment.
pub(super) struct Deferred {
    pub session: u64,
    pub work: Later,
    pub pause: Pause,
    /// Whether an older job for the same work has nothing left to do, so that
    /// the limit counts from this one.
    pub starts_anew: bool,
    pub job: Job,
}

pub(super) enum Command {
    Open {
        session: u64,
        /// Released only after the `BlockingWriter` in the same map entry, so a
        /// waiting opener learns about the lock release and not earlier.
        lease: WriterSlotLease,
        open: OpenAttempt,
        ready: mpsc::Sender<std::result::Result<(), store::StoreError>>,
    },
    Run {
        session: u64,
        job: Job,
    },
    Defer(Deferred),
    /// Run every deferred job this worker holds, then answer.
    Settle {
        done: mpsc::Sender<()>,
    },
    Close {
        session: u64,
        done: mpsc::Sender<()>,
    },
}

pub(super) struct Worker {
    index: usize,
    commands: mpsc::Sender<Command>,
    /// Whether a thread serves the queue. Senders queue under this lock and a
    /// thread ends under it, so no command is left in a queue nobody reads.
    running: Mutex<bool>,
    /// Locked by the thread for as long as it runs.
    desk: Mutex<Desk>,
}

/// What a worker keeps between two threads.
struct Desk {
    commands: mpsc::Receiver<Command>,
    sessions: Sessions,
    waiting: DeferredJobs,
}

/// The workers by index, unset until a session needs one.
static POOL: [OnceLock<Worker>; MAX_WORKERS] = [const { OnceLock::new() }; MAX_WORKERS];

/// Session handles are unique forever, so a `Run` queued for a closed session
/// can never reach a session that opened later.
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static ON_WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The most writer threads this process will use.
pub(super) fn pool_size() -> usize {
    // Read once: on Linux the answer comes from the process's cgroup files.
    static SIZE: LazyLock<usize> = LazyLock::new(|| {
        std::thread::available_parallelism()
            .map_or(1, std::num::NonZero::get)
            .clamp(MIN_WORKERS, MAX_WORKERS)
    });
    *SIZE
}

impl Worker {
    fn new(index: usize) -> Self {
        let (commands, receiver) = mpsc::channel();
        Self {
            index,
            commands,
            running: Mutex::new(false),
            desk: Mutex::new(Desk {
                commands: receiver,
                sessions: Sessions::new(),
                waiting: DeferredJobs::default(),
            }),
        }
    }

    fn running(&self) -> MutexGuard<'_, bool> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queue `command`, starting a thread when none is running.
    ///
    /// On failure the command comes back inside the error, so the caller can
    /// settle state it moved into it (the slot lease) after releasing the locks
    /// it holds.
    pub(super) fn send(&'static self, command: Command) -> std::result::Result<(), mpsc::SendError<Command>> {
        let mut running = self.running();
        if !*running {
            let thread = std::thread::Builder::new()
                .name(format!("{WORKER_NAME}-{}", self.index))
                .spawn(|| self.work());
            if let Err(error) = thread {
                crate::logging::error(&format!("Session writer worker {} did not start: {error}", self.index));
                return Err(mpsc::SendError(command));
            }
            *running = true;
        }
        self.commands.send(command)
    }

    fn work(&self) {
        ON_WORKER.with(|flag| flag.set(true));
        // A panic in a job closes one session. One anywhere else must not leave
        // the queue without a reader.
        while catch_unwind(AssertUnwindSafe(|| self.serve())).is_err() {
            crate::logging::error(&format!("Session writer worker {} panicked and goes on", self.index));
        }
    }
}

/// Worker that owns `key`.
///
/// The registry key is already canonicalized, so two spellings of one session
/// directory cannot land on different workers and open two `BlockingWriter`s
/// for one lock. `DefaultHasher::new()` is keyed identically for every instance,
/// so a key maps to the same worker for the life of the process; a `RandomState`
/// here would re-bucket on every call.
pub(super) fn worker(key: &Key) -> &'static Worker {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut hasher);
    let index = (hasher.finish() % pool_size() as u64) as usize;
    POOL[index].get_or_init(|| Worker::new(index))
}

/// Wait until the derived files of every commit answered so far are written.
///
/// A reader in this process that lists sessions right after a commit calls it
/// first, so that it reads the files instead of every log behind them.
pub(super) fn settle() {
    if on_worker_thread() {
        return;
    }
    #[cfg(test)]
    let _tests = super::event_actor::tests::UNSETTLED
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    let (done, settled) = mpsc::channel();
    for worker in POOL.iter().filter_map(OnceLock::get) {
        // A thread ends only when no job is left, so a worker without one has none.
        let running = worker.running();
        if *running && worker.commands.send(Command::Settle { done: done.clone() }).is_err() {
            crate::logging::warn("Session writer worker has no queue");
        }
    }
    drop(done);
    settled.iter().for_each(drop);
}

/// True on a pool worker. Blocking there would wait on the very thread that is
/// running the caller, so `Writer::call` and `Writer::drop` turn it into an
/// error instead of a deadlock.
pub(super) fn on_worker_thread() -> bool {
    ON_WORKER.with(std::cell::Cell::get)
}

/// Register a new session handle for the worker's map.
pub(super) fn next_session() -> u64 {
    NEXT_SESSION.fetch_add(1, Ordering::Relaxed)
}

struct SessionWriter {
    /// Declared before the lease so the file lock is released before the lease
    /// notifies a waiting opener of the same slot.
    writer: store::BlockingWriter,
    _lease: WriterSlotLease,
}

type Sessions = HashMap<u64, Box<SessionWriter>>;

/// Run `job` on its session's writer, closing only that session if it panics.
fn run_job(sessions: &mut Sessions, session: u64, job: Job) {
    // A closed or panicked session has no entry. Dropping the job drops its
    // reply sender, so the waiting caller fails with a lost reply rather than
    // hanging.
    let Some(entry) = sessions.get_mut(&session) else {
        crate::logging::warn("Session writer is gone; queued commit failed");
        return;
    };
    if catch_unwind(AssertUnwindSafe(move || job(&mut entry.writer))).is_err() {
        // Drop this one entry: the BlockingWriter releases its file lock before
        // the lease notifies the slot.
        sessions.remove(&session);
        crate::logging::error(&format!("Session writer job panicked; closed only session {session}"));
    }
}

/// One deferred job and when it runs.
struct Waiting {
    deferred: Deferred,
    /// When it runs if no command is waiting.
    at: Instant,
    /// When it runs even though commands are waiting.
    latest: Instant,
}

/// The deferred jobs of one worker, at most three per session.
#[derive(Default)]
struct DeferredJobs(Vec<Waiting>);

impl DeferredJobs {
    /// Hold `deferred`, in place of the older job for the same work.
    fn hold(&mut self, deferred: Deferred) {
        let at = Instant::now() + deferred.pause.delay;
        let (session, work) = (deferred.session, deferred.work);
        let older = self
            .0
            .iter_mut()
            .find(|waiting| waiting.deferred.session == session && waiting.deferred.work == work);
        let mut latest = at + deferred.pause.limit;
        if let Some(waiting) = older {
            if !deferred.starts_anew {
                // Newer jobs cannot postpone the work forever.
                latest = waiting.latest;
            }
            *waiting = Waiting {
                deferred,
                at: at.min(latest),
                latest,
            };
            return;
        }
        self.0.push(Waiting { deferred, at, latest });
    }

    /// When the next job runs if nothing else arrives.
    fn next(&self) -> Option<Instant> {
        self.0.iter().map(|waiting| waiting.at).min()
    }

    fn take(&mut self, ready: impl Fn(&Waiting) -> bool) -> Option<Deferred> {
        let index = self.0.iter().position(ready)?;
        Some(self.0.remove(index).deferred)
    }
}

/// Run a deferred job, unless its session is gone and left nothing to publish from.
fn run_deferred(sessions: &mut Sessions, deferred: Deferred) {
    if sessions.contains_key(&deferred.session) {
        run_job(sessions, deferred.session, deferred.job);
    }
}

impl Worker {
    /// Run commands until none has come for [`WORKER_IDLE`].
    fn serve(&self) {
        let mut desk = self.desk.lock().unwrap_or_else(PoisonError::into_inner);
        let Desk {
            commands,
            sessions,
            waiting,
        } = &mut *desk;
        loop {
            let now = Instant::now();
            if let Some(late) = waiting.take(|job| job.latest <= now) {
                run_deferred(sessions, late);
                continue;
            }
            let command = match waiting.next() {
                None => match commands.recv_timeout(WORKER_IDLE) {
                    Ok(command) => command,
                    Err(_) => {
                        let mut running = self.running();
                        // A sender may have queued one before it let go of the lock.
                        let Ok(command) = commands.try_recv() else {
                            *running = false;
                            return;
                        };
                        command
                    }
                },
                // A command that is already queued is returned even when the wait is
                // zero, so commits go first.
                Some(at) => match commands.recv_timeout(at.saturating_duration_since(now)) {
                    Ok(command) => command,
                    Err(_) => {
                        let now = Instant::now();
                        if let Some(due) = waiting.take(|job| job.at <= now) {
                            run_deferred(sessions, due);
                        }
                        continue;
                    }
                },
            };
            match command {
                Command::Open {
                    session,
                    lease,
                    open,
                    ready,
                } => match catch_unwind(AssertUnwindSafe(open)) {
                    Ok(Ok(mut writer)) => {
                        // The writer lives as long as its session, so its probe must
                        // not keep a receipt per read and write: that list only grows.
                        writer.enable_cache(store::ReadProbe::unrecorded());
                        sessions.insert(session, Box::new(SessionWriter { writer, _lease: lease }));
                        if let Err(error) = ready.send(Ok(())) {
                            // The opener went away before it could take the writer;
                            // drop the entry so the session directory is not locked
                            // by a writer nobody owns.
                            sessions.remove(&session);
                            crate::logging::warn(&format!("Session writer open reply was dropped: {error}"));
                        }
                    }
                    Ok(Err(error)) => {
                        if let Err(dropped) = ready.send(Err(error)) {
                            crate::logging::warn(&format!("Session writer open reply was dropped: {dropped}"));
                        }
                    }
                    Err(panic) => {
                        // The opener sees an error and the lease is dropped with the
                        // command, so the slot is free again.
                        crate::logging::error(&format!(
                            "Session writer startup panicked: {}",
                            panic_message(panic.as_ref())
                        ));
                        let failed = store::StoreError::internal(
                            store::StoreErrorCode::Internal,
                            "session writer startup panicked",
                        );
                        if let Err(dropped) = ready.send(Err(failed)) {
                            crate::logging::warn(&format!("Session writer open reply was dropped: {dropped}"));
                        }
                    }
                },
                Command::Run { session, job } => run_job(sessions, session, job),
                Command::Defer(deferred) => waiting.hold(deferred),
                Command::Settle { done } => {
                    while let Some(due) = waiting.take(|_| true) {
                        run_deferred(sessions, due);
                    }
                    // The asker may have stopped waiting; its files are written.
                    let _asker = done.send(());
                }
                Command::Close { session, done } => {
                    while let Some(due) = waiting.take(|job| job.deferred.session == session) {
                        if !due.pause.lapses {
                            run_deferred(sessions, due);
                        }
                    }
                    sessions.remove(&session);
                    if let Err(error) = done.send(()) {
                        crate::logging::warn(&format!("Session writer close reply was dropped: {error}"));
                    }
                }
            }
        }
    }
}

/// Panic payload as text, for the log line only.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        return (*message).to_owned();
    }
    if let Some(message) = payload.downcast_ref::<String>() {
        return message.clone();
    }
    "non-string panic payload".to_owned()
}
