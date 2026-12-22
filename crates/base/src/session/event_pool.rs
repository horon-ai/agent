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
//! A worker's thread starts with the first session that falls to it, so a process
//! with one session has one, and a process that writes none has none.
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
use std::sync::{LazyLock, OnceLock, mpsc};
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

/// Thread name of every pool worker. Tests count threads by this name.
pub(super) const WORKER_NAME: &str = "session-writer";

/// How long waiting commits may hold back a deferred job.
///
/// A session whose files are due is reported busy to a reader in another
/// process, so a worker that never runs out of commits still publishes.
const DEFERRED_LIMIT: Duration = Duration::from_secs(1);

/// Which derived files a deferred job writes. A newer job for the same files
/// replaces the older one, whose result it would overwrite.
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
    /// Whether a session that closes first drops the job. The next reader then
    /// rebuilds the files, as it would after a crash.
    pub lapses: bool,
}

/// Work a commit leaves behind for its worker's next idle moment.
pub(super) struct Deferred {
    pub session: u64,
    pub files: Derived,
    pub pause: Pause,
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

struct Worker {
    commands: mpsc::Sender<Command>,
}

/// The workers by index: unset until a session needs one, `None` when its thread
/// could not be started.
static POOL: [OnceLock<Option<Worker>>; MAX_WORKERS] = [const { OnceLock::new() }; MAX_WORKERS];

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

fn start_worker(index: usize) -> Option<Worker> {
    let (commands, receiver) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name(format!("{WORKER_NAME}-{index}"))
        .spawn(move || {
            ON_WORKER.with(|flag| flag.set(true));
            serve(receiver);
        });
    match spawned {
        Ok(_thread) => Some(Worker { commands }),
        Err(error) => {
            crate::logging::error(&format!("Session writer worker {index} did not start: {error}"));
            None
        }
    }
}

/// Worker that owns `key`, or `None` when no worker could be started.
///
/// The registry key is already canonicalized, so two spellings of one session
/// directory cannot land on different workers and open two `BlockingWriter`s
/// for one lock. `DefaultHasher::new()` is keyed identically for every instance,
/// so a key maps to the same worker for the life of the process; a `RandomState`
/// here would re-bucket on every call. A worker that did not start stays that
/// way, so passing its sessions on to the next one is as stable.
fn worker(key: &Key) -> Option<&'static Worker> {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut hasher);
    let size = pool_size();
    let first = (hasher.finish() % size as u64) as usize;
    (first..first + size).find_map(|index| {
        let index = index % size;
        POOL[index].get_or_init(|| start_worker(index)).as_ref()
    })
}

/// Queue `command` on the worker that owns `key` and hand back that worker's
/// sender for the facade's later jobs.
///
/// On failure the command comes back inside the error, so the caller can settle
/// state it moved into it (the slot lease) after releasing the locks it holds.
pub(super) fn submit(
    key: &Key,
    command: Command,
) -> std::result::Result<mpsc::Sender<Command>, mpsc::SendError<Command>> {
    let Some(worker) = worker(key) else {
        return Err(mpsc::SendError(command));
    };
    worker.commands.send(command).map(|()| worker.commands.clone())
}

/// Wait until the derived files of every commit answered so far are written.
///
/// A reader in this process that lists sessions right after a commit calls it
/// first, because a session whose files are still due is reported busy.
pub(super) fn settle() {
    if on_worker_thread() {
        return;
    }
    let (done, settled) = mpsc::channel();
    // A worker that has not started holds no job either.
    for worker in POOL.iter().filter_map(|worker| worker.get()?.as_ref()) {
        // A worker that is gone holds no job, and its sender is dropped here.
        let _gone = worker.commands.send(Command::Settle { done: done.clone() });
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

type Sessions = HashMap<u64, SessionWriter>;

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

/// The deferred jobs of one worker, at most two per session.
#[derive(Default)]
struct DeferredJobs(Vec<Waiting>);

impl DeferredJobs {
    /// Hold `deferred`, in place of the older job for the same files.
    fn hold(&mut self, deferred: Deferred) {
        let at = Instant::now() + deferred.pause.delay;
        let (session, files) = (deferred.session, deferred.files);
        let older = self
            .0
            .iter_mut()
            .find(|waiting| waiting.deferred.session == session && waiting.deferred.files == files);
        if let Some(waiting) = older {
            // `latest` stays, so newer jobs cannot postpone the files forever.
            waiting.at = at.min(waiting.latest);
            waiting.deferred = deferred;
            return;
        }
        let latest = at + DEFERRED_LIMIT;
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

fn serve(commands: mpsc::Receiver<Command>) {
    let mut sessions = Sessions::new();
    let mut waiting = DeferredJobs::default();
    // The channel is owned by the process-wide pool and never closes, so this
    // loop runs for the life of the process.
    loop {
        let now = Instant::now();
        if let Some(late) = waiting.take(|job| job.latest <= now) {
            run_deferred(&mut sessions, late);
            continue;
        }
        let command = match waiting.next() {
            None => match commands.recv() {
                Ok(command) => command,
                Err(mpsc::RecvError) => return,
            },
            // A command that is already queued is returned even when the wait is
            // zero, so commits go first.
            Some(at) => match commands.recv_timeout(at.saturating_duration_since(now)) {
                Ok(command) => command,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let now = Instant::now();
                    if let Some(due) = waiting.take(|job| job.at <= now) {
                        run_deferred(&mut sessions, due);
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
                    sessions.insert(session, SessionWriter { writer, _lease: lease });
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
                    let failed =
                        store::StoreError::internal(store::StoreErrorCode::Internal, "session writer startup panicked");
                    if let Err(dropped) = ready.send(Err(failed)) {
                        crate::logging::warn(&format!("Session writer open reply was dropped: {dropped}"));
                    }
                }
            },
            Command::Run { session, job } => run_job(&mut sessions, session, job),
            Command::Defer(deferred) => waiting.hold(deferred),
            Command::Settle { done } => {
                while let Some(due) = waiting.take(|_| true) {
                    run_deferred(&mut sessions, due);
                }
                // The asker may have stopped waiting; its files are written.
                let _asker = done.send(());
            }
            Command::Close { session, done } => {
                while let Some(due) = waiting.take(|job| job.deferred.session == session) {
                    if !due.pause.lapses {
                        run_deferred(&mut sessions, due);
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
