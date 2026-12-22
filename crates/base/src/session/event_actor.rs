//! Session-lifetime writer: all commit I/O for a session runs on one pool worker.
//!
//! The facade is unchanged for callers: `call` still blocks until its job ran,
//! jobs of one session still run in submission order, and dropping the last
//! facade still drains queued jobs before the session's file lock is released.
//! What changed is where they run: a fixed set of pool workers (`event_pool`)
//! instead of a thread per session.
use super::event_pool::{Derived, Later, Pause};
use super::persistence::SaveGuard;
use anyhow::{Context, Result, anyhow};
use horon_agent_session_store as store;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, TryLockError, Weak, mpsc};
use std::time::Duration;

/// One registry key per session directory.
///
/// The writer's file lock uses the canonicalized root, so keying the registry on
/// the raw root would let `/tmp/x` and `/private/tmp/x` (or a symlinked home)
/// become two writers for one session; the second would then fail Busy against
/// the first one's lock. Canonicalize the deepest existing ancestor and re-attach
/// the missing components, so the key is the same before and after the first
/// writer creates the directory.
fn registry_key(root: &std::path::Path, id: &str) -> std::path::PathBuf {
    let mut existing = root;
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(canonical) = existing.canonicalize() {
            let mut key = canonical;
            for part in missing.iter().rev() {
                key.push(part);
            }
            return key.join(id);
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_os_string());
                existing = parent;
            }
            _ => return root.join(id),
        }
    }
}

enum Startup {
    Recover,
    Exchange,
}

/// What makes a commit durable that was answered before it was.
///
/// It runs again until it succeeds, so it must accept work it has already done.
pub(super) type Confirm = Box<dyn Fn(&mut store::BlockingWriter) -> Result<()> + Send>;

/// What a commit answers.
pub(super) struct Committed<T> {
    pub value: T,
    /// The log it left behind, taken before anything else touches the file. Its
    /// confirmation may be running already, and Windows lets nobody look at a
    /// file before the disk has it.
    pub log: Option<store::LogIdentity>,
}

/// How long an answered commit waits for others to share its confirmation.
///
/// A flush that is running holds up the next commit. So it lets a tool pass that
/// only looks at something, which takes milliseconds between the commit of its call
/// and that of its result, and runs beside one that takes longer, or else the next
/// commit that has to be durable would pay for it. A model takes far longer to
/// answer than all of this.
pub(super) const SHARED_CONFIRMATION: Pause = Pause {
    delay: Duration::from_millis(10),
    limit: Duration::from_millis(30),
    lapses: false,
};

/// What a confirmation does besides flushing the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Publishes {
    /// The state of its session, which that of a newer commit replaces.
    State,
    /// Something of its own, so it runs even when a newer one follows.
    Row,
}

/// The commits that were answered before the disk confirmed them.
#[derive(Default)]
struct Owed {
    /// What makes them durable, oldest first. Every one flushes the whole log.
    confirms: Vec<(Publishes, Confirm)>,
    /// Keeps a shutdown waiting for them.
    open: Option<SaveGuard>,
    /// Whether the last attempt failed. The next commit then tries again before
    /// it is answered.
    failed: bool,
}

impl Owed {
    fn of(owed: &Mutex<Self>) -> MutexGuard<'_, Self> {
        owed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Confirm every commit answered so far. The first one flushes the log for
    /// all of them.
    fn settle(owed: &Mutex<Self>, writer: &mut store::BlockingWriter) -> Result<()> {
        let mut owed = Self::of(owed);
        // A shutdown waits for this attempt, not for a disk that keeps failing.
        let _open = owed.open.take();
        while let Some((_, confirm)) = owed.confirms.first() {
            if let Err(error) = confirm(writer) {
                owed.failed = true;
                return Err(error.context("an earlier commit of this session is not durable"));
            }
            drop(owed.confirms.remove(0));
        }
        owed.failed = false;
        Ok(())
    }

    /// Take out the confirmation a newer commit's stands for. Every commit does,
    /// so it is the last one or there is none.
    fn take_replaced(owed: &Mutex<Self>) -> Option<(Publishes, Confirm)> {
        Self::of(owed)
            .confirms
            .pop_if(|(publishes, _)| *publishes == Publishes::State)
    }

    /// Try again what failed, so that no commit is answered on top of it.
    fn settle_failed(owed: &Mutex<Self>, writer: &mut store::BlockingWriter) -> Result<()> {
        if Self::of(owed).failed {
            return Self::settle(owed, writer);
        }
        Ok(())
    }
}

pub(super) struct Writer {
    _slot: Arc<WriterSlot>,
    /// Handle of this session in its worker's map; never reused.
    session: u64,
    worker: Option<&'static super::event_pool::Worker>,
    owed: Arc<Mutex<Owed>>,
    /// Whether any commit was answered ahead of its confirmation.
    went_ahead: AtomicBool,
    /// Whether the session was found without a migration receipt.
    pub(super) has_no_receipt: AtomicBool,
    operation: Mutex<Operation>,
    #[cfg(any(test, feature = "test-support"))]
    preparation_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    drop_started: Mutex<Option<mpsc::Sender<()>>>,
}

pub(super) struct Operation {
    incarnation: store::EventId,
    generation: u64,
    pub retry_required: bool,
}

impl Operation {
    pub(super) fn snapshot(&self) -> super::SessionGeneration {
        super::SessionGeneration {
            incarnation: self.incarnation.clone(),
            generation: self.generation,
        }
    }

    pub(super) fn advance(&mut self) -> Result<()> {
        self.generation = self.generation.checked_add(1).ok_or_else(|| {
            store::StoreError::internal(store::StoreErrorCode::Internal, "session generation exhausted")
        })?;
        Ok(())
    }
}

impl std::fmt::Debug for Writer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionWriter")
    }
}

// A slot survives the last facade until its writer releases the file lock.
type Key = std::path::PathBuf;
type Writers = std::collections::HashMap<Key, Weak<WriterSlot>>;
static WRITERS: std::sync::LazyLock<Mutex<Writers>> = std::sync::LazyLock::new(|| Mutex::new(Writers::new()));

pub(super) struct WriterSlot {
    key: Key,
    state: Mutex<SlotState>,
    stopped: Condvar,
}

#[derive(Default)]
struct SlotState {
    writer: Weak<Writer>,
    running: bool,
}

impl Drop for WriterSlot {
    fn drop(&mut self) {
        let this = self as *const WriterSlot;
        let mut writers = WRITERS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if writers
            .get(&self.key)
            .is_some_and(|slot| std::ptr::eq(slot.as_ptr(), this))
        {
            writers.remove(&self.key);
        }
    }
}

/// Marks the session slot as running for as long as its writer holds the lock.
///
/// The pool worker keeps this next to the `BlockingWriter`, and declares the
/// writer first, so the lock is released before this drop notifies a waiting
/// opener of the same session.
pub(super) struct WriterSlotLease(pub(super) Arc<WriterSlot>);

impl Drop for WriterSlotLease {
    fn drop(&mut self) {
        // The BlockingWriter was dropped first, including its OS file lock.
        let mut state = self.0.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.writer = Weak::new();
        state.running = false;
        self.0.stopped.notify_all();
    }
}

impl Writer {
    pub(super) fn registered(paths: &store::SessionPaths, id: &store::SessionId) -> Result<Option<Arc<Self>>> {
        let key = registry_key(paths.root(), id.as_str());
        let slot = {
            let writers = WRITERS.lock().map_err(|_| anyhow!("writer registry poisoned"))?;
            writers.get(&key).and_then(Weak::upgrade)
        };
        let Some(slot) = slot else {
            return Ok(None);
        };
        let state = slot.state.lock().map_err(|_| anyhow!("writer slot poisoned"))?;
        Ok(state.writer.upgrade())
    }

    pub(super) fn open(paths: store::SessionPaths, id: store::SessionId) -> Result<Arc<Self>> {
        Self::open_with_hook(paths, id, Box::new(|_| Ok(())))
    }

    pub(super) fn open_with_hook(
        paths: store::SessionPaths,
        id: store::SessionId,
        hook: store::IoHook,
    ) -> Result<Arc<Self>> {
        Self::start(paths, id, hook, Startup::Recover)
    }

    pub(super) fn open_for_import(paths: store::SessionPaths, id: store::SessionId) -> Result<Arc<Self>> {
        Self::start(paths, id, Box::new(|_| Ok(())), Startup::Exchange)
    }

    fn start(
        paths: store::SessionPaths,
        id: store::SessionId,
        hook: store::IoHook,
        startup: Startup,
    ) -> Result<Arc<Self>> {
        // Opening from a worker would queue the open behind the job that is
        // asking for it. No caller does that; report it instead of deadlocking.
        if super::event_pool::on_worker_thread() {
            return Err(anyhow!("session writer cannot be opened from a pool worker"));
        }
        // The root does not exist before the first writer creates it.
        // SessionId is already validated; BlockingWriter validates all paths before I/O.
        let key = registry_key(paths.root(), id.as_str());
        let requested_root = paths.root().display().to_string();
        let canonical_root = paths
            .root()
            .canonicalize()
            .unwrap_or_else(|_| paths.root().to_path_buf())
            .display()
            .to_string();
        let slot = {
            let mut writers = WRITERS.lock().map_err(|_| anyhow!("writer registry poisoned"))?;
            match writers.get(&key).and_then(Weak::upgrade) {
                Some(slot) => slot,
                None => {
                    let slot = Arc::new(WriterSlot {
                        key: key.clone(),
                        state: Mutex::new(SlotState::default()),
                        stopped: Condvar::new(),
                    });
                    writers.insert(key.clone(), Arc::downgrade(&slot));
                    slot
                }
            }
        };
        // Only this session serializes startup and the previous writer's drain.
        // The process-wide registry is never held during filesystem work.
        let mut state = slot.state.lock().map_err(|_| anyhow!("writer slot poisoned"))?;
        loop {
            if let Some(writer) = state.writer.upgrade() {
                return Ok(writer);
            }
            if !state.running {
                break;
            }
            #[cfg(test)]
            tests::note_waiting(&key);
            state = slot.stopped.wait(state).map_err(|_| anyhow!("writer slot poisoned"))?;
        }
        let session = super::event_pool::next_session();
        let (ready, started) = mpsc::channel();
        let open_paths = paths.clone();
        let open_id = id.clone();
        let open: super::event_pool::OpenAttempt = Box::new(move || {
            store::with_cache_repair(&open_paths, &open_id, || match startup {
                Startup::Recover => store::BlockingWriter::with_hook(open_paths.clone(), open_id.clone(), hook),
                Startup::Exchange => store::BlockingWriter::lock_for_exchange(
                    open_paths.clone(),
                    open_id.clone(),
                    (hook, store::ReadProbe::default()),
                ),
            })
        });
        state.running = true;
        let worker = super::event_pool::worker(&key);
        if let Err(failed) = worker.send(super::event_pool::Command::Open {
            session,
            lease: WriterSlotLease(Arc::clone(&slot)),
            open,
            ready,
        }) {
            state.running = false;
            slot.stopped.notify_all();
            drop(state);
            // Dropping the command drops the lease, which takes the slot
            // state lock this function just released.
            drop(failed);
            return Err(anyhow!("session writer thread did not start"));
        }
        let opened = started.recv().context("session writer startup stopped")?;
        if let Err(error) = &opened
            && error.code == store::StoreErrorCode::Busy
        {
            // Distinguish a real second owner from two spellings of one root:
            // the file lock canonicalizes, the registry key does too, so this
            // line tells the next occurrence which of the two it was.
            crate::logging::warn(&format!(
                "session writer busy: registry_key={} requested_root={requested_root} canonical_root={canonical_root}",
                key.display(),
            ));
        }
        opened.map_err(anyhow::Error::from)?;
        let writer = Arc::new(Self {
            _slot: Arc::clone(&slot),
            session,
            worker: Some(worker),
            owed: Arc::default(),
            went_ahead: AtomicBool::new(false),
            has_no_receipt: AtomicBool::new(false),
            operation: Mutex::new(Operation {
                incarnation: store::EventId::new_v4(),
                generation: 0,
                retry_required: false,
            }),
            #[cfg(any(test, feature = "test-support"))]
            preparation_hook: Mutex::new(None),
            #[cfg(test)]
            drop_started: Mutex::new(None),
        });
        state.writer = Arc::downgrade(&writer);
        Ok(writer)
    }

    pub(super) fn operation(&self) -> Result<MutexGuard<'_, Operation>> {
        self.operation.lock().map_err(|_| {
            store::StoreError::internal(store::StoreErrorCode::Internal, "session operation poisoned").into()
        })
    }

    pub(super) fn try_operation(&self) -> Result<MutexGuard<'_, Operation>> {
        self.operation.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => store::StoreError::busy("session save or import is active").into(),
            TryLockError::Poisoned(_) => {
                store::StoreError::internal(store::StoreErrorCode::Internal, "session operation poisoned").into()
            }
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn set_preparation_hook(&self, hook: Box<dyn FnOnce() + Send>) -> Result<()> {
        *self
            .preparation_hook
            .lock()
            .map_err(|_| anyhow!("preparation hook poisoned"))? = Some(hook);
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn prepare(&self) -> Result<()> {
        let hook = self
            .preparation_hook
            .lock()
            .map_err(|_| anyhow!("preparation hook poisoned"))?
            .take();
        if let Some(hook) = hook {
            hook();
        }
        Ok(())
    }

    /// Run `job` once every commit before it is durable.
    pub(super) fn call<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut store::BlockingWriter) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let owed = Arc::clone(&self.owed);
        self.run(move |writer| {
            Owed::settle(&owed, writer)?;
            job(writer)
        })
    }

    /// Run `append` and answer it once `confirm` made it durable.
    ///
    /// Commits that were answered ahead share its flush. Its state replaces
    /// theirs; what else they publish comes after `append` and before `confirm`,
    /// which may name it.
    pub(super) fn commit<T: Send + 'static>(
        &self,
        append: impl FnOnce(&mut store::BlockingWriter) -> Result<T> + Send + 'static,
        confirm: Confirm,
    ) -> Result<Committed<T>> {
        let owed = Arc::clone(&self.owed);
        self.run(move |writer| {
            Owed::settle_failed(&owed, writer)?;
            let value = writer.batched(|writer| {
                let value = append(writer)?;
                let replaced = Owed::take_replaced(&owed);
                if let Err(error) = Owed::settle(&owed, writer).and_then(|()| confirm(writer)) {
                    // Nothing stands for it now, so it is owed again.
                    let mut owed = Owed::of(&owed);
                    owed.failed |= replaced.is_some();
                    owed.confirms.extend(replaced);
                    return Err(error);
                }
                anyhow::Ok(value)
            })?;
            Ok(Committed {
                value,
                log: writer.log_identity(),
            })
        })
    }

    /// Run `append` and answer it before `confirm` makes it durable.
    ///
    /// `confirm` follows after `shared`, or with the next job that has to be
    /// durable if that comes first, and covers every commit answered until then.
    /// When it fails, the next commit tries it again first and fails with its
    /// error if it fails once more, so no commit is answered on top of one the
    /// disk refused.
    pub(super) fn commit_ahead<T: Send + 'static>(
        &self,
        append: impl FnOnce(&mut store::BlockingWriter) -> Result<T> + Send + 'static,
        (publishes, confirm): (Publishes, Confirm),
        shared: Pause,
    ) -> Result<Committed<T>> {
        self.went_ahead.store(true, Ordering::Relaxed);
        let owed = Arc::clone(&self.owed);
        // A shutdown waits for the confirmation as it does for the answer.
        let open = SaveGuard::extend();
        let (committed, none_owed) = self.run(move |writer| {
            Owed::settle_failed(&owed, writer)?;
            let value = writer.batched_ahead(append)?;
            // A commit that had to be durable may have confirmed the earlier ones.
            let none_owed = Owed::of(&owed).confirms.is_empty();
            drop(Owed::take_replaced(&owed));
            let mut owed = Owed::of(&owed);
            owed.confirms.push((publishes, confirm));
            owed.open.get_or_insert(open);
            let committed = Committed {
                value,
                log: writer.log_identity(),
            };
            Ok((committed, none_owed))
        })?;
        let owed = Arc::clone(&self.owed);
        self.leave((Later::Confirmation, none_owed), shared, move |writer| {
            if let Err(error) = Owed::settle(&owed, writer) {
                crate::logging::warn(&format!("{error:#}; the session's next commit tries again"));
            }
        })?;
        Ok(committed)
    }

    fn run<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut store::BlockingWriter) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        // A job that waits for the worker running it never returns; other
        // sessions on that worker would wait with it.
        if super::event_pool::on_worker_thread() {
            return Err(anyhow!("session writer cannot be called from a pool worker"));
        }
        let (reply, result) = mpsc::channel();
        self.worker
            .context("writer already stopped")?
            .send(super::event_pool::Command::Run {
                session: self.session,
                job: Box::new(move |writer| {
                    if reply.send(job(writer)).is_err() {
                        crate::logging::warn("Session commit reply was cancelled; its records are retained");
                    }
                }),
            })
            .map_err(|_| anyhow!("session writer stopped"))?;
        result.recv().context("session writer reply lost")?
    }

    /// Leave `job`, which writes derived files, to the worker's next idle moment.
    ///
    /// Nothing reports whether the job ran, and a session that closes first may
    /// leave it out. It runs after the commits it derives from are confirmed.
    pub(super) fn defer(
        &self,
        files: Derived,
        pause: Pause,
        job: impl FnOnce(&mut store::BlockingWriter) + Send + 'static,
    ) -> Result<()> {
        let owed = Arc::clone(&self.owed);
        self.leave((Later::Files(files), false), pause, move |writer| {
            if let Err(error) = Owed::settle(&owed, writer) {
                crate::logging::warn(&format!("{error:#}; the session's next commit tries again"));
            }
            job(writer);
        })
    }

    fn leave(
        &self,
        (work, starts_anew): (Later, bool),
        pause: Pause,
        job: impl FnOnce(&mut store::BlockingWriter) + Send + 'static,
    ) -> Result<()> {
        self.worker
            .context("writer already stopped")?
            .send(super::event_pool::Command::Defer(super::event_pool::Deferred {
                session: self.session,
                work,
                pause,
                starts_anew,
                job: Box::new(job),
            }))
            .map_err(|_| anyhow!("session writer stopped"))
    }

    /// Queue a job without waiting for it, so a test can have work in flight.
    #[cfg(test)]
    pub(super) fn enqueue_job(&self, job: impl FnOnce(&mut store::BlockingWriter) + Send + 'static) -> Result<()> {
        self.worker
            .context("writer already stopped")?
            .send(super::event_pool::Command::Run {
                session: self.session,
                job: Box::new(job),
            })
            .map_err(|_| anyhow!("session writer stopped"))
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        #[cfg(test)]
        tests::note_drop_started(self);
        let Some(worker) = self.worker.take() else {
            return;
        };
        if self.went_ahead.load(Ordering::Relaxed) {
            // The last chance for a commit whose confirmation failed.
            let owed = Arc::clone(&self.owed);
            let settle = super::event_pool::Command::Run {
                session: self.session,
                job: Box::new(move |writer| {
                    if let Err(error) = Owed::settle(&owed, writer) {
                        crate::logging::error(&format!("Session closed, but {error:#}"));
                    }
                }),
            };
            if worker.send(settle).is_err() {
                return;
            }
        }
        let (done, closed) = mpsc::channel();
        if worker
            .send(super::event_pool::Command::Close {
                session: self.session,
                done,
            })
            .is_err()
        {
            return;
        }
        if super::event_pool::on_worker_thread() {
            // The close is queued behind the job this thread is running; waiting
            // for its ack would wait for ourselves.
            return;
        }
        if closed.recv().is_err() {
            crate::logging::warn("Session writer pool stopped before this session drained");
        }
    }
}

#[cfg(test)]
#[path = "event_actor_tests.rs"]
pub(super) mod tests;
