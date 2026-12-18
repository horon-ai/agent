//! Per-attempt stream output tracking for provider retry loops.
//!
//! Retry loops re-invoke a provider's `stream_response` with the same event
//! sender after a transient transport fault (e.g. TLS `BadRecordMac`, idle
//! timeout, connection reset). If the failed attempt already streamed output
//! to the consumer, blindly replaying the request duplicates that output.
//!
//! [`track_attempt_output`] wraps the outer sender for the duration of one
//! attempt and records whether any *replay-visible* event passed through. On a
//! retryable failure the loop can then emit [`StreamEvent::RetryRollback`] so
//! consumers discard the partial output before the replay streams in.
//!
//! This is safe for horon-agent's HTTP providers because tools are only executed by
//! the agent loop *after* the stream completes; a partially streamed attempt
//! has no side effects. The Claude CLI path is the exception (the CLI executes
//! tools live mid-stream) and keeps its no-retry-after-output guard instead.

use anyhow::Result;
use horon_agent_message_types::StreamEvent;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Whether an event renders as content on the consumer side, such that
/// replaying the request after it was emitted would visibly duplicate output.
///
/// Status-style events (connection phases, token usage snapshots, transport
/// labels) are excluded: consumers overwrite rather than accumulate them, so a
/// replay is harmless.
fn stream_event_is_replay_visible(event: &StreamEvent) -> bool {
    match event {
        StreamEvent::TextDelta(_)
        | StreamEvent::TextSuffixReplace { .. }
        | StreamEvent::TextDone
        | StreamEvent::ToolUseStart { .. }
        | StreamEvent::ToolInputDelta(_)
        | StreamEvent::ToolInputDeltaFor { .. }
        | StreamEvent::ToolUseEndFor { .. }
        | StreamEvent::ToolUseSignatureFor { .. }
        | StreamEvent::ToolUseEnd
        | StreamEvent::ToolUseSignature(_)
        | StreamEvent::ToolResult { .. }
        | StreamEvent::GeneratedImage { .. }
        | StreamEvent::ThinkingDelta(_)
        | StreamEvent::ThinkingSignatureDelta(_)
        | StreamEvent::OpenAIReasoning { .. }
        | StreamEvent::MessageEnd { .. }
        | StreamEvent::Compaction { .. }
        | StreamEvent::NativeToolCall { .. }
        | StreamEvent::ProviderNative { .. } => true,
        StreamEvent::ThinkingStart
        | StreamEvent::ThinkingEnd
        | StreamEvent::ThinkingDone { .. }
        | StreamEvent::RetryRollback { .. }
        | StreamEvent::TokenUsage { .. }
        | StreamEvent::ConnectionType { .. }
        | StreamEvent::ConnectionPhase { .. }
        | StreamEvent::StatusDetail { .. }
        | StreamEvent::Error { .. }
        | StreamEvent::SessionId(_)
        | StreamEvent::UpstreamProvider { .. } => false,
    }
}

/// Handle returned by [`track_attempt_output`]. Await [`AttemptGuard::finish`]
/// after the attempt completes (and after dropping the attempt sender) to
/// drain in-flight events and learn whether the attempt streamed output.
pub struct AttemptGuard {
    saw_output: Arc<AtomicBool>,
    forwarder: JoinHandle<()>,
}

impl AttemptGuard {
    /// Wait for all events the attempt buffered to be forwarded to the outer
    /// sender (preserving ordering relative to any subsequent rollback event),
    /// then report whether any replay-visible output was emitted.
    pub async fn finish(mut self) -> bool {
        let _ = (&mut self.forwarder).await;
        self.saw_output.load(Ordering::SeqCst)
    }
}

impl Drop for AttemptGuard {
    fn drop(&mut self) {
        self.forwarder.abort();
    }
}

/// Wrap `outer` for a single retry attempt. Returns a sender to pass into the
/// attempt's `stream_response` call and a guard that reports whether the
/// attempt emitted replay-visible output.
///
/// All events are forwarded in order to `outer`. The forwarder ends when the
/// attempt sender (and all its clones) are dropped, so callers must drop the
/// returned sender (usually implicit: `stream_response` consumes it) before
/// awaiting the guard.
pub fn track_attempt_output(
    outer: mpsc::Sender<Result<StreamEvent>>,
) -> (mpsc::Sender<Result<StreamEvent>>, AttemptGuard) {
    let (attempt_tx, mut attempt_rx) = mpsc::channel::<Result<StreamEvent>>(32);
    let saw_output = Arc::new(AtomicBool::new(false));
    let saw_output_writer = Arc::clone(&saw_output);
    let forwarder = tokio::spawn(async move {
        loop {
            let item = tokio::select! {
                biased;
                _ = outer.closed() => break,
                item = attempt_rx.recv() => match item {
                    Some(item) => item,
                    None => break,
                },
            };
            if let Ok(event) = &item
                && stream_event_is_replay_visible(event)
            {
                saw_output_writer.store(true, Ordering::SeqCst);
            }
            if outer.send(item).await.is_err() {
                // Consumer hung up; closing the attempt channel lets the
                // in-flight attempt observe `tx.closed()` / send errors.
                break;
            }
        }
    });
    (attempt_tx, AttemptGuard { saw_output, forwarder })
}

/// Exponential backoff with +/-20% jitter for provider retry loops.
///
/// Pure exponential backoff retries every in-flight session in lockstep during
/// a correlated upstream outage (thundering herd). Jitter spreads the retries
/// out. `attempt` is the 0-based index of the attempt about to run (so the
/// first retry, `attempt == 1`, waits ~`base_ms`).
pub fn retry_backoff_delay(attempt: u32, base_ms: u64) -> std::time::Duration {
    use rand::Rng;
    let exp = base_ms.saturating_mul(1u64 << attempt.saturating_sub(1).min(16));
    let jittered = (exp as f64 * rand::rng().random_range(0.8..1.2)) as u64;
    std::time::Duration::from_millis(jittered.max(1))
}
