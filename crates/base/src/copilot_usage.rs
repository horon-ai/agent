//! Local Copilot usage tracking
//!
//! Tracks request counts and token usage locally since GitHub Copilot
//! doesn't expose a usage API. Data persists to ~/.horon/copilot_usage.json.

use std::path::PathBuf;
use std::sync::Mutex;

static TRACKER: Mutex<Option<CopilotUsageTracker>> = Mutex::new(None);

fn usage_path() -> PathBuf {
    crate::storage::horon_agent_dir()
        .unwrap_or_else(|_| PathBuf::from(".").join(".horon"))
        .join("copilot_usage.json")
}

pub use horon_agent_usage_types::{AllTimeUsage, CopilotUsageTracker, DayUsage, MonthUsage};

fn roll_if_needed(tracker: &mut CopilotUsageTracker) {
    let now = horon_agent_time::Timestamp::now();
    let today = crate::util::utc_date(now);
    let month = crate::util::utc_month(now);

    if tracker.today.date != today {
        tracker.today = DayUsage {
            date: today,
            ..Default::default()
        };
    }
    if tracker.month.month != month {
        tracker.month = MonthUsage {
            month,
            ..Default::default()
        };
    }
}

fn record_usage(tracker: &mut CopilotUsageTracker, input_tokens: u64, output_tokens: u64, is_premium: bool) {
    roll_if_needed(tracker);

    tracker.today.requests += 1;
    tracker.today.input_tokens += input_tokens;
    tracker.today.output_tokens += output_tokens;
    if is_premium {
        tracker.today.premium_requests += 1;
    }

    tracker.month.requests += 1;
    tracker.month.input_tokens += input_tokens;
    tracker.month.output_tokens += output_tokens;
    if is_premium {
        tracker.month.premium_requests += 1;
    }

    tracker.all_time.requests += 1;
    tracker.all_time.input_tokens += input_tokens;
    tracker.all_time.output_tokens += output_tokens;
    if is_premium {
        tracker.all_time.premium_requests += 1;
    }

    save_tracker(tracker);
}
fn load_tracker() -> CopilotUsageTracker {
    let path = usage_path();
    crate::storage::read_json(&path).unwrap_or_default()
}

fn save_tracker(tracker: &CopilotUsageTracker) {
    let path = usage_path();
    let _ = crate::storage::write_json(&path, tracker);
}

/// Record a completed Copilot request.
pub fn record_request(input_tokens: u64, output_tokens: u64, is_premium: bool) {
    let mut guard = match TRACKER.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let tracker = guard.get_or_insert_with(load_tracker);
    record_usage(tracker, input_tokens, output_tokens, is_premium);
}

/// Get current usage snapshot.
pub fn get_usage() -> CopilotUsageTracker {
    let mut guard = match TRACKER.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let tracker = guard.get_or_insert_with(load_tracker);
    roll_if_needed(tracker);
    tracker.clone()
}
