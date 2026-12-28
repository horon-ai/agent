//! Adaptive usage calculator for ambient mode scheduling.
//!
//! Tracks per-call token usage (user vs ambient), maintains a rolling usage log,
//! and computes adaptive intervals for ambient cycles based on rate limit headroom.
use crate::storage;
use horon_agent_time::{Duration as ChronoDuration, Timestamp};
use std::path::PathBuf;
use std::time::Duration;

// ---------------------------------------------------------------------------
// Usage record types
// ---------------------------------------------------------------------------

pub use horon_agent_ambient_types::{RateLimitInfo, UsageRecord, UsageSource};

// ---------------------------------------------------------------------------
// Usage log — rolling, persisted to disk
// ---------------------------------------------------------------------------

/// How often to auto-save (every N records added).
const SAVE_INTERVAL: usize = 10;

/// Records older than this are pruned on save.
const PRUNE_AGE_HOURS: i64 = 24;

/// Rolling window over which `[ambient] api_daily_budget` is enforced.
pub const DAILY_BUDGET_WINDOW: Duration = Duration::from_secs(PRUNE_AGE_HOURS as u64 * 60 * 60);

pub struct UsageLog {
    records: Vec<UsageRecord>,
    path: PathBuf,
    unsaved_count: usize,
}

impl UsageLog {
    /// Load (or create) the usage log from the default path.
    pub fn load() -> Self {
        Self::load_from(Self::default_path())
    }

    /// Load (or create) the usage log from an explicit file path.
    pub fn load_from(path: PathBuf) -> Self {
        let records: Vec<UsageRecord> = if path.exists() {
            storage::read_json(&path).unwrap_or_default()
        } else {
            Vec::new()
        };
        UsageLog {
            records,
            path,
            unsaved_count: 0,
        }
    }

    /// Refresh from disk so spending recorded by another cycle or handle is visible.
    pub fn reload(&mut self) {
        self.records = if self.path.exists() {
            match storage::read_json(&self.path) {
                Ok(records) => records,
                Err(err) => {
                    crate::logging::warn(&format!(
                        "Failed to read ambient usage log '{}': {}",
                        self.path.display(),
                        err
                    ));
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        self.unsaved_count = 0;
    }

    fn default_path() -> PathBuf {
        storage::horon_agent_dir()
            .unwrap_or_else(|_| std::env::temp_dir())
            .join("ambient")
            .join("usage.json")
    }

    /// Add a record and periodically save.
    pub fn record(&mut self, record: UsageRecord) {
        self.records.push(record);
        self.unsaved_count += 1;
        if self.unsaved_count >= SAVE_INTERVAL
            && let Err(err) = self.save()
        {
            crate::logging::warn(&format!(
                "Failed to persist ambient usage log '{}': {}",
                self.path.display(),
                err
            ));
        }
    }

    /// Add a record and persist immediately so a restart cannot refund spent tokens.
    pub fn record_and_save(&mut self, record: UsageRecord) -> anyhow::Result<()> {
        self.records.push(record);
        self.unsaved_count += 1;
        self.save()
    }

    /// Rolling average of *user* token usage per minute over `window`.
    pub fn user_rate_per_minute(&self, window: Duration) -> f32 {
        self.rate_per_minute(UsageSource::User, window)
    }

    /// Rolling average of *ambient* token usage per minute over `window`.
    pub fn ambient_rate_per_minute(&self, window: Duration) -> f32 {
        self.rate_per_minute(UsageSource::Ambient, window)
    }

    /// Total tokens for a given source within `window` ending at `now`.
    pub fn total_tokens_in_window_at(&self, source: &UsageSource, now: Timestamp, window: Duration) -> u64 {
        let delta = ChronoDuration::try_from(window).unwrap_or(ChronoDuration::ZERO);
        let cutoff = now - delta;
        self.records
            .iter()
            .filter(|r| r.source == *source && r.timestamp >= cutoff)
            .fold(0u64, |acc, r| acc.saturating_add(r.total_tokens()))
    }

    /// Total tokens for a given source within a window.
    pub fn total_tokens_in_window(&self, source: &UsageSource, window: Duration) -> u64 {
        self.total_tokens_in_window_at(source, Timestamp::now(), window)
    }

    /// Ambient tokens spent in the rolling 24-hour window ending at `now`.
    pub fn ambient_tokens_last_24h_at(&self, now: Timestamp) -> u64 {
        self.total_tokens_in_window_at(&UsageSource::Ambient, now, DAILY_BUDGET_WINDOW)
    }

    /// Remaining ambient tokens under `daily_budget` at `now`.
    pub fn remaining_daily_budget_at(&self, now: Timestamp, daily_budget: u64) -> u64 {
        daily_budget.saturating_sub(self.ambient_tokens_last_24h_at(now))
    }

    /// Earliest time after `now` when rolling 24-hour ambient usage drops below
    /// `daily_budget`. Returns `None` when budget is already available or when
    /// `daily_budget == 0` (which cannot recover by waiting).
    pub fn next_daily_budget_reset_at(&self, now: Timestamp, daily_budget: u64) -> Option<Timestamp> {
        if daily_budget == 0 {
            return None;
        }
        let window = ChronoDuration::hours(PRUNE_AGE_HOURS);
        let cutoff = now - window;
        let mut active: Vec<(Timestamp, u64)> = self
            .records
            .iter()
            .filter(|r| r.source == UsageSource::Ambient && r.timestamp >= cutoff)
            .map(|r| (r.timestamp, r.total_tokens()))
            .collect();
        let mut total = active.iter().fold(0u64, |acc, (_, tokens)| acc.saturating_add(*tokens));
        if total < daily_budget {
            return None;
        }
        active.sort_by_key(|(ts, _)| *ts);
        for (ts, tokens) in active {
            total = total.saturating_sub(tokens);
            if total < daily_budget {
                return Some(ts + window);
            }
        }
        None
    }

    /// Average tokens per ambient cycle (last N cycles).
    pub fn avg_tokens_per_ambient_cycle(&self, last_n: usize) -> Option<f64> {
        let ambient: Vec<u64> = self
            .records
            .iter()
            .rev()
            .filter(|r| r.source == UsageSource::Ambient)
            .take(last_n)
            .map(|r| r.total_tokens())
            .collect();
        if ambient.is_empty() {
            return None;
        }
        let sum: u64 = ambient.iter().sum();
        Some(sum as f64 / ambient.len() as f64)
    }

    /// Persist to disk, pruning old records.
    pub fn save(&mut self) -> anyhow::Result<()> {
        self.prune();
        storage::write_json(&self.path, &self.records)?;
        self.unsaved_count = 0;
        Ok(())
    }

    // -- internal helpers ---------------------------------------------------

    fn rate_per_minute(&self, source: UsageSource, window: Duration) -> f32 {
        let cutoff = Timestamp::now() - ChronoDuration::try_from(window).unwrap_or_default();
        let total: u64 = self
            .records
            .iter()
            .filter(|r| r.source == source && r.timestamp >= cutoff)
            .map(|r| r.total_tokens())
            .sum();
        let minutes = window.as_secs_f32() / 60.0;
        if minutes > 0.0 { total as f32 / minutes } else { 0.0 }
    }

    fn prune(&mut self) {
        let cutoff = Timestamp::now() - ChronoDuration::hours(PRUNE_AGE_HOURS);
        self.records.retain(|r| r.timestamp >= cutoff);
    }
}

// ---------------------------------------------------------------------------
// Scheduler config
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct AmbientSchedulerConfig {
    pub min_interval_minutes: u32,
    pub max_interval_minutes: u32,
    pub pause_on_active_session: bool,
    /// Fraction of remaining budget reserved for user. 0.8 means ambient gets
    /// at most 20% of headroom.
    pub user_budget_reserve: f32,
}

impl Default for AmbientSchedulerConfig {
    fn default() -> Self {
        AmbientSchedulerConfig {
            min_interval_minutes: 5,
            max_interval_minutes: 120,
            pause_on_active_session: true,
            user_budget_reserve: 0.8,
        }
    }
}

// ---------------------------------------------------------------------------
// Adaptive scheduler
// ---------------------------------------------------------------------------

pub struct AdaptiveScheduler {
    pub usage_log: UsageLog,
    pub config: AmbientSchedulerConfig,
    /// Exponential backoff multiplier (doubles on rate limit hits).
    backoff_multiplier: u32,
    /// Whether a user session is currently active.
    user_active: bool,
}

impl AdaptiveScheduler {
    pub fn new(config: AmbientSchedulerConfig) -> Self {
        AdaptiveScheduler {
            usage_log: UsageLog::load(),
            config,
            backoff_multiplier: 1,
            user_active: false,
        }
    }

    fn interval_bounds(&self) -> (Duration, Duration) {
        let a = Duration::from_secs(self.config.min_interval_minutes as u64 * 60);
        let b = Duration::from_secs(self.config.max_interval_minutes as u64 * 60);
        if a <= b { (a, b) } else { (b, a) }
    }

    /// Core interval calculation for the ambient scheduler.
    pub fn calculate_interval(&self, rate_limit_info: Option<&RateLimitInfo>) -> Duration {
        let (min, max) = self.interval_bounds();

        // If no rate limit info, fall back to max interval.
        let info = match rate_limit_info {
            Some(i) => i,
            None => return self.apply_backoff(max),
        };

        // window_remaining = reset_time - now
        let window_remaining_secs = info
            .reset_at
            .map(|r| {
                let diff = r - Timestamp::now();
                diff.whole_seconds().max(0) as f64
            })
            .unwrap_or(3600.0); // default 1 hour if unknown

        let tokens_remaining = info.remaining_tokens.unwrap_or(0) as f64;

        if tokens_remaining <= 0.0 || window_remaining_secs <= 0.0 {
            return self.apply_backoff(max);
        }

        // Estimate user consumption from rolling history (last hour).
        let user_rate = self.usage_log.user_rate_per_minute(Duration::from_secs(3600)) as f64;

        // Project user usage for rest of window.
        let window_remaining_minutes = window_remaining_secs / 60.0;
        let user_projected = user_rate * window_remaining_minutes;

        // Ambient budget = (remaining - user_projected) * (1 - reserve)
        let ambient_fraction = 1.0 - self.config.user_budget_reserve as f64;
        let ambient_budget = (tokens_remaining - user_projected) * ambient_fraction;

        if !ambient_budget.is_finite() || ambient_budget <= 0.0 {
            // No headroom — wait until window resets.
            return self.apply_backoff(max);
        }

        // Estimate cost per ambient cycle from recent cycles.
        let tokens_per_cycle = self.usage_log.avg_tokens_per_ambient_cycle(5).unwrap_or(10_000.0); // conservative default

        let cycles_available = if tokens_per_cycle > 0.0 {
            ambient_budget / tokens_per_cycle
        } else {
            0.0
        };

        let interval_secs = if cycles_available > 0.0 {
            window_remaining_secs / cycles_available
        } else {
            window_remaining_secs
        };

        let interval = if interval_secs.is_finite() && interval_secs >= 0.0 {
            Duration::from_secs_f64(interval_secs.min(max.as_secs_f64()))
        } else {
            max
        };
        self.apply_backoff(interval.clamp(min, max))
    }

    /// Returns `true` if the scheduler thinks ambient should pause (user active).
    pub fn should_pause(&self) -> bool {
        self.config.pause_on_active_session && self.user_active
    }

    /// Mark user session state.
    pub fn set_user_active(&mut self, active: bool) {
        self.user_active = active;
    }

    /// Called when a provider rate limit error occurs.
    pub fn on_rate_limit_hit(&mut self) {
        self.backoff_multiplier = self.backoff_multiplier.saturating_mul(2).min(64);
    }

    /// Called after a successful ambient cycle.
    pub fn on_successful_cycle(&mut self) {
        self.backoff_multiplier = 1;
    }

    // -- internal --

    fn apply_backoff(&self, interval: Duration) -> Duration {
        let (min, max) = self.interval_bounds();
        let adjusted = interval.saturating_mul(self.backoff_multiplier);
        adjusted.clamp(min, max)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------
