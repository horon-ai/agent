//! Process-wide "keep the machine awake while horon-agent is working".
//!
//! The shared daemon hosts every session, so one inhibitor in that process is
//! enough to keep the machine awake while any session is streaming or
//! processing. The operating-system mechanism lives in each adapter
//! ([`SleepInhibitor`]); the policy that keeps it honest lives here, so no
//! caller branches on the operating system:
//!
//! - a bounded helper is replaced before its lifetime ends, and the replacement
//!   starts before the old one is released, so a closed lid cannot suspend the
//!   machine in the gap;
//! - a helper that exits unsuccessfully is retried with exponential backoff
//!   (logind refuses new locks around suspend/resume) rather than disabled for
//!   the rest of the process lifetime.

use std::time::{Duration, Instant};

use horon_agent_platform_api::log::{PlatformLogLevel, log};
use horon_agent_platform_api::{InhibitorState, SleepInhibitor};

use crate::Current;
use crate::PlatformAdapter;

/// The inhibitor the current operating system provides.
pub type Inhibitor = <Current as PlatformAdapter>::Inhibitor;

/// Legacy/global override shared with the desktop app: when set, never inhibit.
const DISABLE_ENV: &str = "HORON_AGENT_DISABLE_POWER_INHIBIT";

/// How long a replaced helper is kept alive after its successor is started.
///
/// logind re-evaluates a closed lid on every event, so even a few milliseconds
/// without a registered lock suspend the machine. The new helper needs time to
/// register over D-Bus before the old one may go.
const HANDOVER_OVERLAP: Duration = Duration::from_secs(3);

/// First retry delay after an inhibitor helper fails (for example because
/// logind refuses new locks while a suspend/resume is still in progress).
/// Doubles on each consecutive failure up to [`MAX_RETRY_BACKOFF`].
const INITIAL_RETRY_BACKOFF: Duration = Duration::from_secs(10);
const MAX_RETRY_BACKOFF: Duration = Duration::from_secs(600);

/// Best-effort inhibitor that keeps the machine awake while active work exists.
pub struct PowerInhibitor<I: SleepInhibitor = Inhibitor> {
    handle: Option<I>,
    acquired_at: Option<Instant>,
    /// Previous helper kept alive until its replacement has had time to register.
    retiring: Option<I>,
    available: bool,
    /// After a helper failure, do not start another before this instant.
    retry_at: Option<Instant>,
    retry_backoff: Duration,
}

impl<I: SleepInhibitor> Default for PowerInhibitor<I> {
    fn default() -> Self {
        Self::new()
    }
}

impl<I: SleepInhibitor> PowerInhibitor<I> {
    /// Build an inhibitor. It is available on a supported platform unless the
    /// legacy `HORON_AGENT_DISABLE_POWER_INHIBIT` escape hatch is set.
    ///
    /// The user-facing config toggle is deliberately not baked in here: the
    /// caller evaluates it per reconcile (via [`PowerInhibitor::set_active`]) so
    /// it can be flipped at runtime in either direction without a restart.
    pub fn new() -> Self {
        let supported = I::supported();
        Self {
            handle: None,
            acquired_at: None,
            retiring: None,
            available: supported && std::env::var_os(DISABLE_ENV).is_none(),
            retry_at: None,
            retry_backoff: INITIAL_RETRY_BACKOFF,
        }
    }

    /// Whether this inhibitor can actually do anything here.
    pub fn is_available(&self) -> bool {
        self.available
    }

    /// Reconcile the guard against the desired active state. Safe to call
    /// frequently; it is idempotent and refreshes a bounded helper.
    pub fn set_active(&mut self, active: bool) {
        if active && self.available {
            self.acquire();
        } else {
            self.release();
        }
    }

    fn acquire(&mut self) {
        let now = Instant::now();
        let state = self.handle.as_mut().map(SleepInhibitor::state);
        if state == Some(InhibitorState::Failed) {
            // Usually transient: logind rejects new locks while a suspend or
            // resume is in progress. Back off and retry rather than giving up
            // for the rest of the process lifetime.
            warn(&format!(
                "power_inhibit: inhibitor exited unsuccessfully; retrying in {}s",
                self.retry_backoff.as_secs()
            ));
            self.release();
            self.retry_at = Some(now + self.retry_backoff);
            self.retry_backoff = (self.retry_backoff * 2).min(MAX_RETRY_BACKOFF);
            return;
        }
        if self.retry_at.is_some_and(|at| now < at) {
            return;
        }

        let healthy = self.handle.is_some() && state == Some(InhibitorState::Holding);
        if healthy
            && self
                .acquired_at
                .is_some_and(|at| now.saturating_duration_since(at) >= HANDOVER_OVERLAP)
        {
            // The replacement has had time to register: a lock that survived
            // this long is working, so reset the failure backoff too.
            self.retire_previous();
            self.retry_backoff = INITIAL_RETRY_BACKOFF;
        }
        let fresh = self.handle.as_ref().is_some_and(|handle| !handle.needs_refresh());
        if healthy && fresh {
            return;
        }

        // Either there is no helper, it exited, or its lifetime is nearly over.
        // Make before break: keep a still-running helper alive until the new one
        // has registered, otherwise a closed lid suspends in the gap.
        self.retire_previous();
        self.acquired_at = None;
        if let Some(handle) = self.handle.take() {
            if healthy {
                self.retiring = Some(handle);
            } else {
                drop(handle);
            }
        }

        match I::start() {
            Ok(handle) => {
                self.handle = Some(handle);
                self.acquired_at = Some(now);
            }
            Err(error) => {
                warn(&format!("power_inhibit: failed to acquire inhibitor: {error}"));
                self.available = false;
            }
        }
    }

    fn release(&mut self) {
        self.acquired_at = None;
        self.retire_previous();
        if let Some(handle) = self.handle.take() {
            drop(handle);
        }
    }

    fn retire_previous(&mut self) {
        if let Some(handle) = self.retiring.take() {
            drop(handle);
        }
    }
}

impl<I: SleepInhibitor> Drop for PowerInhibitor<I> {
    fn drop(&mut self) {
        self.release();
    }
}

fn warn(message: &str) {
    log(PlatformLogLevel::Warn, message);
}
