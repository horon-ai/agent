use std::time::Duration;

use futures::{StreamExt, stream};
use horon_agent_message_types::StreamEvent;
use horon_agent_provider_core::EventStream;
use tokio::time::{Instant, timeout_at};

impl super::OpenAiCompatibleProvider {
    /// Set independent limits for startup and silence during a streamed response.
    pub fn with_stream_timeouts(mut self, first_event: Option<Duration>, idle: Option<Duration>) -> Self {
        if let Some(shared) = self.shared_mut() {
            shared.stream_first_event_timeout = first_event;
            shared.stream_idle_timeout = idle;
        }
        self
    }

    /// Resolve the global idle budget at request time, using the same effort as
    /// the wire request. A profile's explicit idle timeout is already final.
    pub fn with_default_stream_idle_timeout(mut self, resolve: fn(Option<&str>) -> Duration) -> Self {
        if let Some(shared) = self.shared_mut() {
            shared.default_stream_idle_timeout = Some(resolve);
        }
        self
    }
}

pub(super) fn first_event_error() -> anyhow::Error {
    anyhow::anyhow!("Provider stream timed out waiting for its first meaningful event")
}

pub(super) fn apply(stream: EventStream, first: Option<Instant>, idle: Option<Duration>) -> EventStream {
    if first.is_none() && idle.is_none() {
        return stream;
    }

    Box::pin(stream::unfold(Some((stream, first, false)), move |state| async move {
        let (mut stream, mut deadline, mut started) = state?;
        let next = match deadline {
            Some(at) => match timeout_at(at, stream.next()).await {
                Ok(next) => next,
                Err(_) => {
                    let error = if started {
                        anyhow::anyhow!("Provider stream idle timeout waiting for the next meaningful event")
                    } else {
                        first_event_error()
                    };
                    return Some((Err(error), None));
                }
            },
            None => stream.next().await,
        }?;

        if let Ok(event) = &next
            && represents_progress(event)
        {
            started = true;
            deadline = idle.and_then(|budget| Instant::now().checked_add(budget));
        }
        Some((next, Some((stream, deadline, started))))
    }))
}

fn represents_progress(event: &StreamEvent) -> bool {
    // The wire parsers already discard SSE comments and protocol pings.
    // Anthropic also reports input-token usage in the message-start metadata.
    match event {
        StreamEvent::ConnectionType { .. }
        | StreamEvent::ConnectionPhase { .. }
        | StreamEvent::StatusDetail { .. }
        | StreamEvent::SessionId(_)
        | StreamEvent::UpstreamProvider { .. }
        | StreamEvent::TokenUsage { .. }
        | StreamEvent::Error { .. } => false,
        StreamEvent::TextDelta(text) | StreamEvent::ThinkingDelta(text) => !text.is_empty(),
        _ => true,
    }
}
