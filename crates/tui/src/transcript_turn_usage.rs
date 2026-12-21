//! Time, output speed and cache use for the turn started by this terminal.

use std::time::{Duration, Instant};

use horon_agent_sdk::api::ApiEvent;

use super::{Item, Transcript};

/// Shortest streaming time a turn's speed is stated for; below it the figure is
/// mostly timer and delivery noise.
const MIN_GENERATION: Duration = Duration::from_millis(500);

/// A completed turn's footer: how long it ran, how fast the model wrote and how
/// much of its prompt came from the provider's cache.
///
/// The figures are taken once, when the turn ends, and kept with the item: the
/// renderer never reads a clock or asks the turn again, so a frame costs the
/// same whether or not the footer is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnMetrics {
    /// Wall time from the message being sent to the turn ending, in
    /// milliseconds.
    pub elapsed_ms: u64,
    /// Output tokens of the calls that streamed, and the milliseconds from each
    /// call's first token to its last, added together. `None` when too little
    /// was streamed to state a speed.
    pub speed: Option<(u64, u64)>,
    /// Prompt tokens read from the cache, and all prompt tokens, added over the
    /// turn's calls. `None` when no call reported a cache count, which is not
    /// the same as a turn that missed on every call.
    pub cache: Option<(u64, u64)>,
}

/// The turn in progress, while the client is measuring it.
///
/// Counts are added as they arrive, with saturation, rather than read as a
/// difference of session totals, so a counter that resets or moves backwards can
/// never subtract here.
#[derive(Debug)]
pub(super) struct Turn {
    /// When the message was handed to the harness.
    started: Instant,
    /// When the provider call in flight streamed its first and latest token.
    call: Option<(Instant, Instant)>,
    /// Output tokens of the calls whose streaming time was measured.
    streamed_output: u64,
    /// The streaming time of those calls.
    generation: Duration,
    /// Prompt tokens of every call that reported usage.
    prompt: u64,
    /// Cache reads, once any call reported a cache count.
    cache_read: Option<u64>,
}

impl Turn {
    fn new(started: Instant) -> Self {
        Self {
            started,
            call: None,
            streamed_output: 0,
            generation: Duration::ZERO,
            prompt: 0,
            cache_read: None,
        }
    }

    /// Follow one event that arrived at `now`.
    ///
    /// A call is timed from its first streamed token (text, reasoning or a tool
    /// call's arguments) to its last one, so neither the wait for the first
    /// token nor the tools that run afterwards slow the figure down. A call that
    /// streamed in one piece has no duration and is left out of the speed.
    fn observe(&mut self, event: &ApiEvent, now: Instant) {
        match event {
            ApiEvent::TextDelta { .. } | ApiEvent::ReasoningDelta { .. } | ApiEvent::ToolInputDelta { .. } => {
                let first = self.call.map_or(now, |(first, _)| first);
                self.call = Some((first, now));
            }
            other => self.observe_without_clock(other),
        }
    }

    fn observe_without_clock(&mut self, event: &ApiEvent) {
        match event {
            // An empty replacement retracts the attempt that was streaming, so
            // the retry is timed from its own first token.
            ApiEvent::TextReplace { text, .. } if text.is_empty() => self.call = None,
            ApiEvent::TokenUsage {
                input,
                output,
                cache_read_input,
                cache_creation_input,
                ..
            } => {
                if let Some((first, last)) = self.call.take()
                    && *output > 0
                    && last > first
                {
                    self.streamed_output = self.streamed_output.saturating_add(*output);
                    self.generation = self.generation.saturating_add(last.duration_since(first));
                }
                let read = cache_read_input.unwrap_or(0);
                self.prompt =
                    self.prompt
                        .saturating_add(prompt_tokens(*input, read, cache_creation_input.unwrap_or(0)));
                if cache_read_input.is_some() {
                    self.cache_read = Some(self.cache_read.unwrap_or(0).saturating_add(read));
                }
            }
            _ => {}
        }
    }

    fn metrics(&self, now: Instant) -> TurnMetrics {
        TurnMetrics {
            elapsed_ms: millis(now.saturating_duration_since(self.started)),
            speed: (self.generation >= MIN_GENERATION).then(|| (self.streamed_output, millis(self.generation))),
            cache: self
                .cache_read
                .filter(|_| self.prompt > 0)
                .map(|read| (read, self.prompt)),
        }
    }
}

/// All the prompt tokens of one call.
///
/// Anthropic reports `input` without the cached tokens, which it counts beside
/// it; the other wires report an `input` that already contains them. The event
/// does not say which, but a part cannot exceed its whole: cache counts larger
/// than `input` are the separate kind.
fn prompt_tokens(input: u64, cache_read: u64, cache_creation: u64) -> u64 {
    let cached = cache_read.saturating_add(cache_creation);
    if cached > input {
        input.saturating_add(cached)
    } else {
        input
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

impl Transcript {
    /// Keep, or stop keeping, a finished turn's footer.
    ///
    /// Read when the turn ends, so a turn already running takes the new value
    /// and a turn that already ended keeps the footer it was drawn with.
    pub fn set_turn_usage(&mut self, show: bool) {
        self.turn_usage = show;
    }

    /// How long the running turn has taken so far, or how long the last one
    /// took; `None` before this client measured a turn.
    pub fn turn_elapsed_ms(&self) -> Option<u64> {
        match &self.turn {
            Some(turn) => Some(millis(turn.started.elapsed())),
            None => self.last_turn_ms,
        }
    }

    /// Start measuring the turn the client is about to send.
    ///
    /// A turn already being measured is replaced: one message is in flight at a
    /// time, so the only way to reach this twice without an end is a send that
    /// never produced a turn.
    pub fn begin_turn(&mut self) {
        self.turn = Some(Turn::new(Instant::now()));
    }

    /// Start measuring a turn that began `ago`: the offline gallery replays a
    /// turn in an instant, and its footer should still read a turn's time.
    pub(crate) fn begin_turn_ago(&mut self, ago: std::time::Duration) {
        let now = Instant::now();
        self.turn = Some(Turn::new(now.checked_sub(ago).unwrap_or(now)));
    }

    /// Add one live event to the turn being measured.
    pub fn measure_turn(&mut self, event: &ApiEvent) {
        let Some(turn) = self.turn.as_mut() else {
            return;
        };
        if matches!(
            event,
            ApiEvent::TextDelta { .. } | ApiEvent::ReasoningDelta { .. } | ApiEvent::ToolInputDelta { .. }
        ) {
            turn.observe(event, Instant::now());
        } else {
            turn.observe_without_clock(event);
        }
    }

    /// Close the turn being measured and draw its footer under it.
    ///
    /// Nothing is drawn for a turn this client did not start, or while
    /// `transcript.turn_usage` is off. The figures are taken once here and
    /// stored with the item, so drawing it later reads no clock.
    pub fn end_turn(&mut self) {
        let Some(turn) = self.turn.take() else {
            return;
        };
        let metrics = turn.metrics(Instant::now());
        self.last_turn_ms = Some(metrics.elapsed_ms);
        if !self.turn_usage {
            return;
        }
        // The answer is committed before the footer, so the footer reads as the
        // last line of the turn rather than sitting above streaming text.
        self.finish_stream();
        self.push_item(Item::TurnUsage(metrics), None);
    }

    /// Stop measuring the turn without drawing anything.
    ///
    /// Used when there is no completed turn to describe: the send never
    /// reached the harness, the connection died, or the session changed.
    pub fn discard_turn(&mut self) {
        self.turn = None;
    }
}
