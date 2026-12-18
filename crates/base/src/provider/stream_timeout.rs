//! Provider-agnostic streaming idle-timeout budgets.
//!
//! Every streaming provider path shares these helpers so a slow reasoning model
//! cannot trip a premature timeout on one transport but not another (issue
//! #434). The base budget comes from config; reasoning effort scales it, because
//! high-effort turns can think silently for many minutes before emitting a
//! single event and would otherwise look like a dead connection.

use std::time::Duration;

/// Largest multiplier [`stream_idle_timeout_multiplier_for_effort`] can return.
///
/// Clients that guard against stalls without knowing the request's reasoning
/// effort must budget against this so they never cancel a stream the provider
/// would still happily accept.
pub const MAX_STREAM_IDLE_TIMEOUT_MULTIPLIER: u32 = 4;

/// Base streaming idle timeout: max time to wait between streamed chunks/events
/// before treating the connection as dead.
///
/// Resolved from `[provider] stream_idle_timeout_secs` /
/// `HORON_AGENT_STREAM_IDLE_TIMEOUT_SECS` (default 180).
pub fn stream_idle_timeout() -> Duration {
    let secs = crate::config::config().provider.stream_idle_timeout_secs.max(1);
    Duration::from_secs(secs)
}

/// Multiplier applied to the base idle timeout for a given reasoning effort.
///
/// The base budget is tuned for ordinary turns that emit tokens promptly. High
/// efforts are silent for far longer, so they need proportionally more headroom.
pub fn stream_idle_timeout_multiplier_for_effort(effort: Option<&str>) -> u32 {
    match effort
        .map(|effort| effort.trim().to_ascii_lowercase())
        .as_deref()
        .unwrap_or("")
    {
        "high" => 2,
        "xhigh" => 3,
        // `swarm`/`swarm-deep` are HoronAgent UI sentinels that resolve to the top
        // wire effort upstream, so budget them like `max`.
        "max" | "swarm" | "swarm-deep" => MAX_STREAM_IDLE_TIMEOUT_MULTIPLIER,
        _ => 1,
    }
}

/// [`stream_idle_timeout`] scaled for the request's reasoning effort.
pub fn stream_idle_timeout_for_effort(effort: Option<&str>) -> Duration {
    stream_idle_timeout().saturating_mul(stream_idle_timeout_multiplier_for_effort(effort))
}

/// [`stream_idle_timeout`] scaled by the maximum effort multiplier.
///
/// Use this where the reasoning effort is unknown but the budget must still
/// outlast any legitimate provider-side wait.
pub fn max_stream_idle_timeout() -> Duration {
    stream_idle_timeout().saturating_mul(MAX_STREAM_IDLE_TIMEOUT_MULTIPLIER)
}
