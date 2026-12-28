//! What ambient mode may spend in 24 hours.
//!
//! Every response of a cycle, and of the agents it starts, is written to
//! `ambient/spend.json`, so a restart does not begin a new day. The budget gates
//! admission: a request already sent settles and is counted, so a cycle can
//! overshoot by the requests in flight.

use anyhow::{Result, bail};
use horon_agent_time::{Duration, Timestamp};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

const WINDOW: Duration = Duration::hours(24);

/// The sessions whose requests ambient mode pays for. A session stays here, as
/// an agent it started may outlive the cycle.
static CHARGED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

fn charged() -> MutexGuard<'static, HashSet<String>> {
    CHARGED.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Limits {
    pub tokens: Option<u64>,
    pub usd: Option<f64>,
}

impl Limits {
    pub fn configured() -> Self {
        let ambient = &crate::config::config().ambient;
        Self {
            tokens: ambient.api_daily_budget,
            usd: ambient.daily_budget_usd,
        }
    }
}

/// One settled response. `usd` is absent when its route has no known price.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Response {
    at: Timestamp,
    tokens: u64,
    usd: Option<f64>,
}

/// The spending of the last 24 hours, oldest first.
#[derive(Debug, Default)]
pub(crate) struct Spent(Vec<Response>);

/// Why no request may be sent now, and when one may again.
#[derive(Debug, PartialEq)]
pub(crate) struct Stop {
    pub reason: String,
    pub until: Timestamp,
}

impl Spent {
    pub fn load(now: Timestamp) -> Result<Self> {
        Self::read(&super::paths::spend_path()?, now)
    }

    fn read(path: &Path, now: Timestamp) -> Result<Self> {
        let mut responses: Vec<Response> = if path.exists() {
            crate::storage::read_json(path)?
        } else {
            Vec::new()
        };
        responses.retain(|response| response.at > now - WINDOW);
        Ok(Self(responses))
    }

    pub fn tokens(&self) -> u64 {
        self.0.iter().map(|response| response.tokens).sum()
    }

    pub fn usd(&self) -> f64 {
        self.0
            .iter()
            .filter_map(|response| response.usd)
            .fold(0.0, |sum, usd| sum + usd)
    }

    pub fn unpriced(&self) -> usize {
        self.0.iter().filter(|response| response.usd.is_none()).count()
    }

    /// The limit that is used up, if one is.
    pub fn stop(&self, limits: Limits, now: Timestamp) -> Option<Stop> {
        let reason = |tokens: u64, usd: f64| match limits {
            Limits { tokens: Some(max), .. } if tokens >= max => {
                Some(format!("its daily budget of {max} tokens ({tokens} used in 24 hours)"))
            }
            Limits { usd: Some(max), .. } if !max.is_finite() || max < 0.0 => {
                Some(format!("an invalid daily budget (${max})"))
            }
            Limits { usd: Some(max), .. } if usd >= max => Some(format!(
                "its daily budget of ${max:.2} (about ${usd:.2} used in 24 hours)"
            )),
            _ => None,
        };
        let (mut tokens, mut usd) = (self.tokens(), self.usd());
        let reason_now = reason(tokens, usd)?;
        let mut until = now + WINDOW;
        for response in &self.0 {
            tokens = tokens.saturating_sub(response.tokens);
            usd -= response.usd.unwrap_or(0.0);
            if reason(tokens, usd).is_none() {
                until = response.at + WINDOW;
                break;
            }
        }
        Some(Stop {
            reason: format!("Ambient mode has reached {reason_now}"),
            until,
        })
    }
}

/// Count the requests of this session from here on.
pub(crate) fn charge(session_id: &str) {
    charged().insert(session_id.to_string());
}

/// Whether ambient mode pays for this session, or for the one that started it.
pub(crate) fn pays_for(session_id: &str, parent_id: Option<&str>) -> bool {
    let mut charged = charged();
    if charged.is_empty() {
        return false;
    }
    if !charged.contains(session_id) && parent_id.is_some_and(|parent| charged.contains(parent)) {
        charged.insert(session_id.to_string());
    }
    charged.contains(session_id)
}

/// Refuse a request once a limit is used up. A record that cannot be read
/// refuses too, but only when there is a limit it would have to prove.
pub(crate) fn admit(limits: Limits) -> Result<()> {
    if let Some(max) = limits.usd
        && (!max.is_finite() || max < 0.0)
    {
        bail!("[ambient] daily_budget_usd must be a non-negative finite number, got {max}");
    }
    if limits.tokens.is_none() && limits.usd.is_none() {
        return Ok(());
    }
    let now = Timestamp::now();
    if let Some(stop) = Spent::load(now)?.stop(limits, now) {
        bail!("{}; no model request was sent", stop.reason);
    }
    Ok(())
}

/// Write down one settled response.
pub(crate) fn settle(tokens: u64, usd: Option<f64>) -> Result<()> {
    // Agents of one cycle settle at the same time.
    let _one_writer = charged();
    let path = super::paths::spend_path()?;
    let now = Timestamp::now();
    let mut spent = Spent::read(&path, now)?;
    spent.0.push(Response { at: now, tokens, usd });
    crate::storage::write_json(&path, &spent.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_used_up_budget_stops_until_enough_of_it_is_a_day_old() {
        let now = Timestamp::now();
        let at = |hours: i64, tokens, usd| Response {
            at: now - Duration::hours(hours),
            tokens,
            usd,
        };
        let spent = Spent(vec![at(20, 500, Some(0.5)), at(10, 300, None), at(1, 400, Some(0.75))]);
        let stop = |tokens, usd| spent.stop(Limits { tokens, usd }, now);
        assert_eq!(stop(None, None), None);
        assert_eq!(stop(Some(1201), Some(1.26)), None);
        let by_tokens = stop(Some(1200), None).expect("1200 tokens are used");
        assert!(by_tokens.reason.contains("1200 tokens"), "{}", by_tokens.reason);
        assert_eq!(by_tokens.until, now + Duration::hours(4));
        // Both limits have to have room again.
        assert_eq!(
            stop(Some(500), Some(1.0)).expect("used up").until,
            now + Duration::hours(14)
        );
        let by_usd = stop(None, Some(1.25)).expect("1.25 USD used");
        assert!(by_usd.reason.contains("$1.25"), "{}", by_usd.reason);
        assert_eq!(by_usd.until, now + Duration::hours(4));
        assert!(stop(None, Some(f64::NAN)).is_some());
        assert!(
            admit(Limits {
                tokens: None,
                usd: Some(f64::NAN)
            })
            .is_err()
        );
        assert!(
            admit(Limits {
                tokens: None,
                usd: Some(-1.0)
            })
            .is_err()
        );
        assert_eq!(stop(Some(0), None).expect("no budget").until, now + WINDOW);
    }

    #[test]
    fn an_agent_started_by_a_cycle_is_paid_from_the_same_budget() {
        assert!(!pays_for("budget-child", Some("budget-cycle")));
        charge("budget-cycle");
        assert!(pays_for("budget-child", Some("budget-cycle")));
        assert!(pays_for("budget-grandchild", Some("budget-child")));
        assert!(!pays_for("budget-other", Some("budget-user")));
        assert!(!pays_for("budget-other", None));
    }
}
