//! Test helpers shared by the skill modules.
//!
//! The perf counters are process-wide, so a test that asserts a delta must hold
//! [`counter_lock`] for its whole measured window and run with
//! `--test-threads=1`. The lock is not reentrant: a test that already holds it
//! must not take it again.

use std::cell::Cell;
use std::sync::{Mutex, MutexGuard};

static COUNTER_LOCK: Mutex<()> = Mutex::new(());

/// Serialize the tests that reset or read the process-wide counters.
pub(crate) fn counter_lock() -> MutexGuard<'static, ()> {
    COUNTER_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

thread_local! {
    /// Directory scans performed by this test thread.
    ///
    /// The process-wide `skill_dir_reads` counter is shared with every test
    /// running in parallel, so a delta read from it can only be trusted while
    /// nothing else runs. Discovery also records each scan here, which gives a
    /// test its own measurement no sibling test can contaminate.
    static DIR_SCANS: Cell<u64> = const { Cell::new(0) };
    /// SKILL.md files discovery read for this test thread, kept for the same
    /// reason as [`DIR_SCANS`].
    static FILE_READS: Cell<u64> = const { Cell::new(0) };
}

pub(crate) fn record_dir_scan() {
    DIR_SCANS.with(|scans| scans.set(scans.get() + 1));
}

pub(crate) fn record_file_reads(files: u64) {
    FILE_READS.with(|reads| reads.set(reads.get() + files));
}
