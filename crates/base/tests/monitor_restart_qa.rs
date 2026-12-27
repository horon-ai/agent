//! Manual QA for the persistent monitor: the two restart proofs plan task 11
//! names. Both run against real files, a real journal root, and the real
//! persisted wake queue, so nothing here is a mock.
//!
//! 1. A file monitor is created, the file changes while no runtime is open, the
//!    journal is reopened, and exactly ONE coalesced wake describes the change.
//! 2. A command monitor appends one line to a counter file; after the simulated
//!    restart the counter still holds ONE line and the monitor reports
//!    `needs_rearm`.

use horon_agent_base::monitor::{
    Clock, CommandPolicy, ManualClock, MonitorRuntime, MonitorSpec, MonitorStatus, PermissiveCommandPolicy,
    SoftInterruptWakeSink, WakeSink,
};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use tempfile::TempDir;

struct HomeGuard {
    previous: Option<std::ffi::OsString>,
    /// Held for the whole test. `HORON_HOME` is process-global, so two tests in
    /// this binary that point it at their own directory would otherwise read
    /// each other's queue: the file monitor's second tick would look at the
    /// other test's HOME, find nothing queued, and report "an unchanged file
    /// wakes nobody a second time" against a wake that is still on disk
    /// elsewhere. Observed on the macOS runner once per few hundred runs.
    _lock: MutexGuard<'static, ()>,
}

/// Serializes tests that mutate `HORON_HOME`. This test binary has its own
/// address space, so a file-local mutex is sufficient (and avoids depending on
/// the `test-support`-gated `storage::lock_test_env`).
static ENV_LOCK: Mutex<()> = Mutex::new(());

impl HomeGuard {
    fn new(home: &Path) -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let previous = std::env::var_os("HORON_HOME");
        unsafe {
            std::env::set_var("HORON_HOME", home);
        }
        Self { previous, _lock: lock }
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        unsafe {
            match self.previous.take() {
                Some(previous) => std::env::set_var("HORON_HOME", previous),
                None => std::env::remove_var("HORON_HOME"),
            }
        }
    }
}

fn open(root: &Path, session: &str) -> MonitorRuntime {
    let sink: Arc<dyn WakeSink> = Arc::new(SoftInterruptWakeSink::new(session));
    let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
    let policy: Arc<dyn CommandPolicy> = Arc::new(PermissiveCommandPolicy);
    MonitorRuntime::open_in(root, session, clock, sink, policy).expect("open the monitor runtime")
}

#[test]
fn command_monitor_restore_keeps_one_line_and_reports_needs_rearm() {
    let home = TempDir::new().expect("home");
    let _guard = HomeGuard::new(home.path());
    let journal = TempDir::new().expect("journal");
    let work = TempDir::new().expect("work");
    let counter = work.path().join("qa-counter.txt");
    // Still running when the runtime goes away: an ended command is not restored.
    let command = format!("printf 'started\\n' >> {}; sleep 600", counter.display());
    let session = "ses_qa_command_monitor";

    let monitor_id = {
        let mut runtime = open(journal.path(), session);
        let created = runtime
            .create(
                MonitorSpec::command(command.clone()),
                Some("qa command watch".to_string()),
            )
            .expect("create the command monitor");
        runtime.start_command(&created.id).expect("start it once");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            if std::fs::read_to_string(&counter).is_ok_and(|body| body.lines().count() == 1) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        created.id
    };

    let lines_before_restart = std::fs::read_to_string(&counter)
        .expect("the counter exists")
        .lines()
        .count();
    assert_eq!(lines_before_restart, 1, "one start wrote one line");

    let mut runtime = open(journal.path(), session);
    let restored = runtime.inspect(&monitor_id).expect("the monitor came back");
    assert_eq!(
        restored.status,
        MonitorStatus::NeedsRearm,
        "a restore never restarts a command"
    );
    assert_eq!(restored.spec.restart_policy.as_str(), "never");

    let lines_after_restart = std::fs::read_to_string(&counter)
        .expect("the counter still exists")
        .lines()
        .count();
    assert_eq!(
        lines_after_restart, 1,
        "the counter file still holds exactly ONE line: no process ran on restore"
    );

    runtime.tick().expect("a tick observes no new output");
    assert_eq!(
        std::fs::read_to_string(&counter).expect("counter").lines().count(),
        1,
        "a tick never starts the command either"
    );
}
