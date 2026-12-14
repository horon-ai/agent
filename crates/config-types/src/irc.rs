//! `[irc]` section of the config: limits and external-session policy for the
//! in-process agent mailbox bus.

use serde::{Deserialize, Serialize};

/// How external cross-session IRC requests are authorized by default.
///
/// Internal messaging within a session's own `subagents` (`task`) family or
/// `swarm` (`swarm_id`) is always allowed without prompting. This policy
/// governs only messages across unrelated sessions or swarms in the same daemon.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum IrcExternalPolicy {
    /// Prompt the attached user (fail-closed if unattended or timed out).
    #[default]
    Ask,
    /// Allow external IRC within the daemon without prompting (still subject to
    /// hosting gates, explicit denials, rate limits, and wake budgets).
    Allow,
    /// Reject external IRC unless explicitly granted via `/irc allow`.
    Deny,
    /// Always require explicit confirmation on the target session side before
    /// delivering an external message.
    Confirm,
}

impl IrcExternalPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Allow => "allow",
            Self::Deny => "deny",
            Self::Confirm => "confirm",
        }
    }

    /// Parse a policy name, returning `None` for unknown values.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "ask" => Some(Self::Ask),
            "allow" => Some(Self::Allow),
            "deny" | "off" | "block" => Some(Self::Deny),
            "confirm" => Some(Self::Confirm),
            _ => None,
        }
    }
}

/// Lenient deserialization matching [`crate::ApprovalMode`]: an unrecognized
/// value falls back to `ask` (fail-closed prompt) instead of breaking startup.
impl<'de> Deserialize<'de> for IrcExternalPolicy {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(Self::parse(&value).unwrap_or(Self::Ask))
    }
}

/// Bounds and external-session rules applied to the in-process IRC mailbox bus.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct IrcConfig {
    /// Messages kept per mailbox before the oldest is dropped. Default: 100.
    pub mailbox_cap: usize,
    /// Largest accepted message body in bytes. Default: 65536.
    pub max_body_bytes: usize,
    /// Longest a single `wait` may block, in seconds. Default: 300.
    pub wait_max_secs: u64,
    /// Broadcast legs delivered concurrently. Default: 16.
    pub broadcast_concurrency: usize,
    /// Default policy for external cross-session IRC (`ask`, `allow`, `deny`, `confirm`).
    /// Default: `ask`.
    pub external_policy: IrcExternalPolicy,
    /// Seconds to wait for an interactive external-IRC consent reply before
    /// failing closed. Default: 60.
    pub consent_timeout_secs: u64,
    /// Maximum messages one `(sender, recipient)` pair may send per window.
    /// Default: 30.
    pub peer_rate_limit: usize,
    /// Sliding window length for `peer_rate_limit`, in seconds. Default: 60.
    pub peer_rate_window_secs: u64,
    /// Maximum external-session auto-wakes one target root session may accept
    /// per window before requiring user input. Default: 20.
    pub external_wake_budget: usize,
    /// Window length for `external_wake_budget`, in seconds. Default: 600.
    pub external_wake_window_secs: u64,
    /// Maximum consecutive unattended IRC-woken auto-turns before loop-breaking.
    /// Default: 8.
    pub max_auto_turns: u32,
}

impl Default for IrcConfig {
    fn default() -> Self {
        Self {
            mailbox_cap: 100,
            max_body_bytes: 65_536,
            wait_max_secs: 300,
            broadcast_concurrency: 16,
            external_policy: IrcExternalPolicy::Ask,
            consent_timeout_secs: 60,
            peer_rate_limit: 30,
            peer_rate_window_secs: 60,
            external_wake_budget: 20,
            external_wake_window_secs: 600,
            max_auto_turns: 8,
        }
    }
}

impl IrcConfig {
    /// The same limits with every numeric value floored at one.
    ///
    /// A zero cap, concurrency, or budget would make the bus drop every
    /// message or stall progress, so the runtime clamps instead of trusting
    /// the file.
    pub fn clamped(&self) -> Self {
        Self {
            mailbox_cap: self.mailbox_cap.max(1),
            max_body_bytes: self.max_body_bytes.max(1),
            wait_max_secs: self.wait_max_secs.max(1),
            broadcast_concurrency: self.broadcast_concurrency.max(1),
            external_policy: self.external_policy,
            consent_timeout_secs: self.consent_timeout_secs.max(1),
            peer_rate_limit: self.peer_rate_limit.max(1),
            peer_rate_window_secs: self.peer_rate_window_secs.max(1),
            external_wake_budget: self.external_wake_budget.max(1),
            external_wake_window_secs: self.external_wake_window_secs.max(1),
            max_auto_turns: self.max_auto_turns.max(1),
        }
    }
}
