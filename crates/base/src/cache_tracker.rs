//! Client-side cache tracking for append-only validation
//!
//! When providers don't report cache tokens, we can still detect cache violations
//! by tracking the message prefix ourselves. If the prefix changes between requests,
//! we know the cache was invalidated.
//!
//! This is a fallback mechanism for providers like Fireworks (via OpenRouter) that
//! have automatic caching but don't report cache hit/miss metrics.

use horon_agent_message_types::{Message, stable_message_hash};
use std::collections::VecDeque;

/// Maximum number of prefix hashes to remember (for detecting intermittent violations)
const MAX_HISTORY: usize = 10;

/// Tracks message prefixes to detect cache violations.
///
/// Lazily boxed so sessions without client cache tracking keep an 8-byte `None`
/// instead of an inline `VecDeque` and violation slot.
#[derive(Debug, Clone, Default)]
pub struct CacheTracker {
    inner: Option<Box<CacheTrackerInner>>,
}

#[derive(Debug, Clone, Default)]
struct CacheTrackerInner {
    /// Hash of the previous message prefix
    previous_prefix_hash: Option<u64>,
    /// Number of messages in the previous request
    previous_message_count: usize,
    /// Turn counter (number of complete request/response cycles)
    turn_count: u32,
    /// History of prefix hashes for debugging
    hash_history: VecDeque<u64>,
    /// Whether append-only was violated on the last request
    last_violation: Option<Box<CacheViolation>>,
}

/// Information about a cache violation
#[derive(Debug, Clone)]
pub struct CacheViolation {
    /// Turn number when violation occurred
    pub turn: u32,
    /// Number of messages at time of violation
    pub message_count: usize,
    /// Expected prefix hash
    pub _expected_hash: String,
    /// Actual prefix hash
    pub _actual_hash: String,
    /// Human-readable reason
    pub reason: String,
}

impl CacheTracker {
    pub fn new() -> Self {
        Self::default()
    }

    fn hash_label(hash: u64) -> String {
        format!("{hash:016x}")
    }

    fn prefix_hashes_for_messages(messages: &[Message]) -> Vec<u64> {
        let mut prefix_hashes = Vec::with_capacity(messages.len());
        for message in messages {
            let message_hash = stable_message_hash(message);
            let prefix_hash = prefix_hashes
                .last()
                .copied()
                .map(|prev| horon_agent_message_types::extend_stable_hash(prev, message_hash))
                .unwrap_or(message_hash);
            prefix_hashes.push(prefix_hash);
        }
        prefix_hashes
    }

    /// Record a request and check for cache violations
    ///
    /// Call this BEFORE sending each request to the provider.
    /// Returns Some(violation) if the append-only property was violated.
    pub fn record_request(&mut self, messages: &[Message]) -> Option<CacheViolation> {
        let prefix_hashes = Self::prefix_hashes_for_messages(messages);
        self.record_prefix_hashes(&prefix_hashes)
    }

    pub fn record_prefix_hashes(&mut self, prefix_hashes: &[u64]) -> Option<CacheViolation> {
        let current_count = prefix_hashes.len();
        let current_full_hash = prefix_hashes.last().copied();
        let previous_count = self.previous_message_count();
        let prefix_hash_at_previous_count = if previous_count == 0 || previous_count > current_count {
            None
        } else {
            Some(prefix_hashes[previous_count - 1])
        };
        self.record_prefix_hash_snapshot(current_count, prefix_hash_at_previous_count, current_full_hash)
    }

    pub fn record_prefix_hash_snapshot(
        &mut self,
        current_count: usize,
        prefix_hash_at_previous_count: Option<u64>,
        current_full_hash: Option<u64>,
    ) -> Option<CacheViolation> {
        let inner = self.inner.get_or_insert_with(Box::default);
        inner.turn_count += 1;

        // First turn - just record the baseline
        if inner.turn_count == 1 || inner.previous_prefix_hash.is_none() {
            let hash = current_full_hash.unwrap_or(0);
            inner.previous_prefix_hash = Some(hash);
            inner.previous_message_count = current_count;
            inner.hash_history.push_back(hash);
            if inner.hash_history.len() > MAX_HISTORY {
                inner.hash_history.pop_front();
            }
            inner.last_violation = None;
            return None;
        }

        let previous_hash = inner.previous_prefix_hash.as_ref()?;
        let previous_count = inner.previous_message_count;

        // For append-only caching, the current messages should START with
        // all the previous messages (same prefix)
        if current_count < previous_count {
            // Messages were removed - definite violation
            let current_hash = current_full_hash.unwrap_or(0);
            let violation = CacheViolation {
                turn: inner.turn_count,
                message_count: current_count,
                _expected_hash: Self::hash_label(*previous_hash),
                _actual_hash: Self::hash_label(current_hash),
                reason: format!(
                    "Messages removed: had {} messages, now have {}",
                    previous_count, current_count
                ),
            };

            // Update state
            inner.previous_prefix_hash = Some(current_hash);
            inner.previous_message_count = current_count;
            inner.hash_history.push_back(current_hash);
            if inner.hash_history.len() > MAX_HISTORY {
                inner.hash_history.pop_front();
            }
            inner.last_violation = Some(Box::new(violation.clone()));
            return Some(violation);
        }

        // Check if the prefix (first N messages) matches
        let prefix_hash = prefix_hash_at_previous_count.unwrap_or(0);

        if prefix_hash != *previous_hash {
            // Prefix changed - violation
            let violation = CacheViolation {
                turn: inner.turn_count,
                message_count: current_count,
                _expected_hash: Self::hash_label(*previous_hash),
                _actual_hash: Self::hash_label(prefix_hash),
                reason: format!(
                    "Prefix modified: first {} messages changed (hash {} -> {})",
                    previous_count,
                    Self::hash_label(*previous_hash),
                    Self::hash_label(prefix_hash)
                ),
            };

            // Update state
            let current_hash = current_full_hash.unwrap_or(0);
            inner.previous_prefix_hash = Some(current_hash);
            inner.previous_message_count = current_count;
            inner.hash_history.push_back(current_hash);
            if inner.hash_history.len() > MAX_HISTORY {
                inner.hash_history.pop_front();
            }
            inner.last_violation = Some(Box::new(violation.clone()));
            return Some(violation);
        }

        // No violation - update state with new full message list
        let full_hash = current_full_hash.unwrap_or(0);
        inner.previous_prefix_hash = Some(full_hash);
        inner.previous_message_count = current_count;
        inner.hash_history.push_back(full_hash);
        if inner.hash_history.len() > MAX_HISTORY {
            inner.hash_history.pop_front();
        }
        inner.last_violation = None;
        None
    }

    /// Get the current turn count
    pub fn turn_count(&self) -> u32 {
        self.inner.as_deref().map_or(0, |inner| inner.turn_count)
    }

    pub fn previous_message_count(&self) -> usize {
        self.inner.as_deref().map_or(0, |inner| inner.previous_message_count)
    }

    /// Reset the tracker (e.g., when switching models or compacting)
    pub fn reset(&mut self) {
        self.inner = None;
    }

    /// Check if we detected a violation on the last request
    pub fn had_violation(&self) -> bool {
        self.inner
            .as_deref()
            .is_some_and(|inner| inner.last_violation.is_some())
    }
}
