//! Returns the memory finished turns freed, once the server has gone quiet.
//!
//! A turn frees most of what it allocated, and the allocator keeps those pages.
//! Releasing them while other turns run would take pages they are about to use
//! again, so the release waits until none is running. Sessions that finish
//! together share one release, and it covers all of them.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How long no turn or session burst may run before the release. In this time
/// the commit that closes a turn and its derived files are written, and the
/// threads that only served the burst end, which hands back what the allocator
/// kept for each.
const QUIET: Duration = Duration::from_millis(300);

/// How long running turns may hold the release back on a server that never rests.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// How often the watchdog samples what the allocator retains.
const WATCHDOG_INTERVAL: Duration = Duration::from_secs(120);

static SCHEDULED: AtomicBool = AtomicBool::new(false);
static ACTIVITY_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Holds [`SCHEDULED`], and clears it also when the runtime drops the task.
struct Schedule;

impl Schedule {
    fn take() -> Option<Self> {
        (!SCHEDULED.swap(true, Ordering::AcqRel)).then_some(Self)
    }
}

impl Drop for Schedule {
    fn drop(&mut self) {
        SCHEDULED.store(false, Ordering::Release);
    }
}

/// Watch for heap that no turn's end released, unless the threshold is off.
///
/// A server that hosts mostly idle sessions rarely reaches [`after_turn`], so
/// what loads and listings freed is checked against the threshold now and then.
pub(super) fn spawn_watchdog() {
    let threshold = crate::process_memory::retention_trim_threshold_bytes();
    if threshold == u64::MAX {
        return;
    }
    tokio::spawn(async move {
        let mut interval = tokio::time::interval_at(tokio::time::Instant::now() + WATCHDOG_INTERVAL, WATCHDOG_INTERVAL);
        loop {
            interval.tick().await;
            crate::process_memory::release_retained_heap_if_excessive(
                "server_retention_watchdog",
                threshold,
                Duration::from_secs(60),
            );
        }
    });
}

/// Schedule one coalesced release for turns or session lifecycle bursts that
/// finish around now.
pub(super) fn after_turn() {
    ACTIVITY_GENERATION.fetch_add(1, Ordering::AcqRel);
    let Some(schedule) = Schedule::take() else {
        return;
    };
    tokio::spawn(async move {
        let started = Instant::now();
        let observed = loop {
            let observed = ACTIVITY_GENERATION.load(Ordering::Acquire);
            tokio::time::sleep(QUIET).await;
            let quiet = !crate::turn_cancel_registry::any_active_turn()
                && ACTIVITY_GENERATION.load(Ordering::Acquire) == observed;
            if quiet || started.elapsed() >= LONGEST_WAIT {
                break observed;
            }
        };
        // Hold `schedule` until the release completes so concurrent bursts never
        // stack multiple threads, and run on a short-lived thread rather than
        // `tokio::task::spawn_blocking` so Tokio does not keep idle blocking
        // pool threads and their stacks/handles alive for 10 seconds afterward.
        let handle = tokio::runtime::Handle::current();
        let spawned = std::thread::Builder::new()
            .name("heap-release".to_string())
            .stack_size(256 * 1024)
            .spawn(move || {
                crate::process_memory::release_retained_heap("server_turn_completed");
                drop(schedule);
                if ACTIVITY_GENERATION.load(Ordering::Acquire) != observed {
                    let _enter = handle.enter();
                    after_turn();
                }
            });
        if let Err(error) = spawned {
            crate::logging::warn(&format!("heap-release thread did not start: {error}"));
            crate::process_memory::release_retained_heap("server_turn_completed");
        }
    });
}
