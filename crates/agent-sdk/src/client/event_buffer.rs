//! The bounded queue behind one [`EventStream`](super::EventStream).

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::thread::Thread;
use std::time::Duration;

use horon_agent_harness_api::ApiEvent;

use crate::errors::{Error, ErrorKind, Result};

/// Limits for one subscription buffer. Control frames get a quarter of each
/// ordinary limit on top of it.
#[derive(Debug, Clone, Copy)]
pub(super) struct BufferLimits {
    ordinary_events: usize,
    ordinary_bytes: usize,
    control_events: usize,
    control_bytes: usize,
}

impl BufferLimits {
    pub(super) fn new(max_buffered_events: usize, max_buffered_bytes: usize) -> Self {
        let ordinary_events = max_buffered_events.max(1);
        let ordinary_bytes = max_buffered_bytes.max(1);
        Self {
            ordinary_events,
            ordinary_bytes,
            control_events: (ordinary_events / 4).max(1),
            control_bytes: (ordinary_bytes / 4).max(1024),
        }
    }
}

/// One frame waiting for its consumer, with the accounting the budget needs.
struct QueuedEvent {
    event: ApiEvent,
    control: bool,
    bytes: usize,
}

#[derive(Default)]
struct BufferState {
    queue: VecDeque<QueuedEvent>,
    ordinary_events: usize,
    ordinary_bytes: usize,
    control_events: usize,
    control_bytes: usize,
    /// No further frames are accepted; the consumer drains and then stops.
    closed: bool,
    /// Terminal error. Delivered through `next_result` once, but kept so
    /// `overflow_error` can keep answering it.
    error: Option<Error>,
    /// Whether `next_result` already handed the error to the consumer.
    error_reported: bool,
    /// The thread to unpark beside [`SubscriptionBuffer::ready`], when the
    /// consumer parks instead of blocking here.
    reader: Option<Thread>,
}

/// A subscription's bounded queue.
///
/// The reader thread only ever locks this briefly and never waits for the
/// consumer to make room, so one stalled subscriber cannot stall the socket for
/// every other subscriber on the connection.
pub(super) struct SubscriptionBuffer {
    state: Mutex<BufferState>,
    ready: Condvar,
    limits: BufferLimits,
}

impl SubscriptionBuffer {
    pub(super) fn new(limits: BufferLimits) -> Self {
        Self {
            state: Mutex::new(BufferState::default()),
            ready: Condvar::new(),
            limits,
        }
    }

    /// Queue one frame without blocking. `false` means the subscription is
    /// finished and should be dropped by the fan-out.
    pub(super) fn push(&self, event: ApiEvent) -> bool {
        let control = is_control_event(&event);
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if state.closed {
            return false;
        }
        if !control && state.error.is_some() {
            // The loss is already recorded and the consumer will be told once.
            // Skip the size estimate as well: a flood must not keep paying for
            // frames that will not be delivered.
            return true;
        }
        let (limit_events, limit_bytes, used_events, used_bytes) = if control {
            (
                self.limits.control_events,
                self.limits.control_bytes,
                state.control_events,
                state.control_bytes,
            )
        } else {
            (
                self.limits.ordinary_events,
                self.limits.ordinary_bytes,
                state.ordinary_events,
                state.ordinary_bytes,
            )
        };
        let bytes = estimate_event_bytes(&event, limit_bytes.saturating_sub(used_bytes));
        if used_events + 1 > limit_events || used_bytes.saturating_add(bytes) > limit_bytes {
            if control {
                // A control frame is the one frame a caller cannot re-derive
                // from the transcript, so the stream closes visibly instead of
                // dropping it.
                state.error = Some(Error::new(
                    ErrorKind::EventBufferOverflow,
                    format!(
                        "control event reserve filled {} events / {} bytes; the event stream was closed rather than dropping an approval, ask, cancellation or terminal frame",
                        self.limits.control_events, self.limits.control_bytes
                    ),
                ));
                state.closed = true;
                clear_queue(&mut state);
            } else {
                if state.error.is_some() {
                    return true;
                }
                // Ordinary frames are reproducible from the transcript: stop
                // buffering them and record the loss, which `pop` reports once
                // the frames already queued have been delivered.
                state.error = Some(Error::new(
                    ErrorKind::EventBufferOverflow,
                    format!(
                        "events consumer fell behind {limit_events} buffered events / {limit_bytes} bytes; ordinary frames were dropped and the stream is closing"
                    ),
                ));
            }
            self.announce(state);
            return true;
        }
        state.queue.push_back(QueuedEvent { event, control, bytes });
        if control {
            state.control_events += 1;
            state.control_bytes += bytes;
        } else {
            state.ordinary_events += 1;
            state.ordinary_bytes += bytes;
        }
        self.announce(state);
        true
    }

    /// Name the thread to unpark whenever [`Self::pop`] has a new answer.
    pub(super) fn unpark_on_event(&self, reader: Thread) {
        if let Ok(mut state) = self.state.lock() {
            state.reader = Some(reader);
        }
    }

    /// Tell the consumer, however it waits, that [`Self::pop`] has a new answer.
    fn announce(&self, state: MutexGuard<'_, BufferState>) {
        let reader = state.reader.clone();
        drop(state);
        self.ready.notify_all();
        if let Some(reader) = reader {
            reader.unpark();
        }
    }

    /// Block for the next frame, or up to `timeout`, reporting the error that
    /// ends the subscription exactly once.
    pub(super) fn pop(&self, timeout: Option<Duration>) -> Result<Option<ApiEvent>> {
        let mut state = self.state.lock().map_err(|_| buffer_poisoned())?;
        loop {
            if let Some(queued) = state.queue.pop_front() {
                if queued.control {
                    state.control_events = state.control_events.saturating_sub(1);
                    state.control_bytes = state.control_bytes.saturating_sub(queued.bytes);
                } else {
                    state.ordinary_events = state.ordinary_events.saturating_sub(1);
                    state.ordinary_bytes = state.ordinary_bytes.saturating_sub(queued.bytes);
                }
                return Ok(Some(queued.event));
            }
            if let Some(error) = state.error.clone() {
                state.closed = true;
                clear_queue(&mut state);
                if state.error_reported {
                    return Ok(None);
                }
                state.error_reported = true;
                return Err(error);
            }
            if state.closed {
                return Ok(None);
            }
            let (next, timed_out) = match timeout {
                None => (self.ready.wait(state).map_err(|_| buffer_poisoned())?, false),
                Some(limit) => {
                    let (next, outcome) = self.ready.wait_timeout(state, limit).map_err(|_| buffer_poisoned())?;
                    (next, outcome.timed_out())
                }
            };
            state = next;
            if timed_out && state.queue.is_empty() && state.error.is_none() && !state.closed {
                return Ok(None);
            }
        }
    }

    /// Mark the subscription finished after the connection closed. Frames that
    /// already arrived stay readable; nothing new is accepted.
    pub(super) fn close(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.closed = true;
            self.announce(state);
        }
    }

    pub(super) fn buffered_events(&self) -> usize {
        self.state.lock().map(|state| state.queue.len()).unwrap_or(0)
    }

    /// How many buffered events came before the first acceptance of a message.
    /// Zero when no acceptance is buffered.
    pub(super) fn events_before_acceptance(&self) -> usize {
        let accepted = |queued: &QueuedEvent| matches!(queued.event, ApiEvent::MessageAccepted { .. });
        self.state
            .lock()
            .map(|state| state.queue.iter().position(accepted).unwrap_or(0))
            .unwrap_or(0)
    }

    pub(super) fn buffered_bytes(&self) -> usize {
        self.state
            .lock()
            .map(|state| state.ordinary_bytes + state.control_bytes)
            .unwrap_or(0)
    }

    pub(super) fn terminal_error(&self) -> Option<Error> {
        self.state.lock().map_or(None, |state| state.error.clone())
    }
}

fn clear_queue(state: &mut BufferState) {
    state.queue.clear();
    state.ordinary_events = 0;
    state.ordinary_bytes = 0;
    state.control_events = 0;
    state.control_bytes = 0;
}

fn buffer_poisoned() -> Error {
    Error::new(ErrorKind::Transport, "event buffer lock was poisoned")
}

/// Frames a caller acts on, which the ordinary budget must never refuse.
///
/// A dropped `TurnDone` hangs a turn, a dropped `PermissionRequest` hangs a
/// tool, and a dropped `ToolDone` loses an outcome the transcript cannot
/// replay. Narration and deltas are the only frames that can be re-read.
fn is_control_event(event: &ApiEvent) -> bool {
    use ApiEvent::*;
    matches!(
        event,
        Error { .. }
            | TurnDone { .. }
            | TurnStopped { .. }
            | MessageAccepted { .. }
            | PermissionRequest { .. }
            | ApprovalPending { .. }
            | ApprovalResolved { .. }
            | ApprovalAck { .. }
            | AskRequested { .. }
            | RunNeedsHumanResume { .. }
            | SoftInterruptInjected { .. }
            | PeerUserMessage { .. }
            | SoftInterruptsCancelled { .. }
            | ToolDone { .. }
            | BackgroundToolResult { .. }
    )
}

/// Estimate one frame's serialized size in bytes, aborting once `ceiling` is
/// passed so a huge payload is not fully serialized just to be refused.
fn estimate_event_bytes(event: &ApiEvent, ceiling: usize) -> usize {
    struct Counter {
        bytes: usize,
        ceiling: usize,
    }
    impl std::io::Write for Counter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.bytes += buf.len();
            if self.bytes > self.ceiling {
                return Err(std::io::Error::other("event exceeds the buffer budget"));
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter { bytes: 0, ceiling };
    match serde_json::to_writer(&mut counter, event) {
        // An error means that the ceiling was passed, which the count shows.
        Ok(()) | Err(_) => counter.bytes,
    }
}
