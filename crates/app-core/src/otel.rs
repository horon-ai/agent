//! OpenTelemetry of what the agent does, on with `[features] otel`: traces,
//! metrics and events, each of which the standard variables can turn off.
//!
//! One turn is one trace: a span for the turn, and under it one for every model
//! call and every tool call. A child agent's turn hangs under the turn that
//! started it. The metrics add the same calls up, with their tokens, their cost
//! and the lines they changed. An event is what neither shows: a session that
//! began, a call that was refused, an answer to an approval, a compaction. Names
//! and attributes follow the OpenTelemetry conventions for generative AI, so a
//! backend that knows them shows models, tokens and tools without any setup.
//!
//! All of it says what ran, how long it took, how many tokens it used and whether
//! it failed. It never carries a prompt, an answer, a tool's input or result, nor
//! the text of an error, which can quote any of them.
//!
//! Recording never waits: an item goes into a bounded queue that [`export`]
//! empties, and a collector that is slow or gone costs items, not turns.

mod events;
mod export;
mod metrics;
mod spans;

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

use serde_json::json;

use crate::agent::Agent;
use crate::provider::Provider;
use events::{Event, Events};
use export::{Attributes, Batch, Exporter, Target};
use metrics::{Instrument, Measurement, Metrics};
use spans::{Span, SpanId, Spans, TraceId};

/// The agent's name in its telemetry.
const AGENT: &str = "horon";
/// How long a process that ends waits for its last items to leave.
const LAST_ITEMS_WAIT: Duration = Duration::from_secs(3);

static GLOBAL: OnceLock<Option<Telemetry>> = OnceLock::new();

fn global() -> Option<&'static Telemetry> {
    GLOBAL
        .get_or_init(|| {
            let on = crate::config::config().features.otel;
            on.then(|| Telemetry::start(|name| std::env::var(name).into_iter().next()))
        })
        .as_ref()
}

/// Whether anything is recorded, for a caller that would work only for this.
pub(crate) fn is_on() -> bool {
    global().is_some()
}

/// A session began or ended; `source` says how.
pub(crate) fn session_lifecycle(session: &str, event_name: &str, source: &str) {
    if let Some(telemetry) = global() {
        telemetry.session_lifecycle(session, event_name, source);
    }
}

/// A turn began. `parent` is the session that started this one, if any.
pub(crate) fn turn_started(session: &str, parent: Option<&str>) {
    if let Some(telemetry) = global() {
        telemetry.turn_started(session, parent);
    }
}

pub(crate) fn turn_ended(session: &str, ok: bool) {
    if let Some(telemetry) = global() {
        telemetry.turn_ended(session, ok);
    }
}

pub(crate) fn tool_finished(session: &str, call: &str, tool: &str, ok: bool, elapsed: Duration) {
    if let Some(telemetry) = global() {
        telemetry.tool_finished(session, call, tool, ok, elapsed);
    }
}

/// A call was refused before it ran. `gate` names what refused it.
pub(crate) fn tool_blocked(session: &str, call: &str, tool: &str, gate: &'static str) {
    if let Some(telemetry) = global() {
        let about = vec![
            ("gen_ai.tool.name", json!(tool)),
            ("gen_ai.tool.call.id", json!(call)),
            ("horon.gate", json!(gate)),
        ];
        telemetry.event(session, "horon.tool.blocked", true, about);
    }
}

/// Somebody answered an approval request, or it was settled without them.
pub(crate) fn approval_resolved(session: &str, approved: bool, via: &str, resolved_by: &str) {
    if let Some(telemetry) = global() {
        let about = vec![
            ("horon.approval.approved", json!(approved)),
            ("horon.approval.via", json!(via)),
            ("horon.approval.resolved_by", json!(resolved_by)),
        ];
        telemetry.event(session, "horon.approval.resolved", false, about);
    }
}

pub(crate) fn compacted(session: &str) {
    if let Some(telemetry) = global() {
        telemetry.event(session, "horon.compaction", false, Vec::new());
    }
}

/// A tool changed this many lines of a file.
pub(crate) fn lines_changed(added: u64, removed: u64) {
    if let Some(telemetry) = global() {
        for (kind, lines) in [("added", added), ("removed", removed)] {
            telemetry.count(&metrics::LINES, lines, vec![("type", json!(kind))]);
        }
    }
}

/// A model call reached `phase`. The phases and their fields are the ones the
/// log records, so the two can never tell different stories.
pub(crate) fn model_phase(agent: &Agent, phase: &str, elapsed: Duration, fields: &[(&str, String)]) {
    if let Some(telemetry) = global()
        && let Some(call) = ModelCall::ended(phase, fields)
    {
        let served = Served::by(agent.provider_handle().as_ref());
        telemetry.model_call(agent.session_id(), &served, &call, elapsed);
        let cost = agent.metered_cost(call.input, call.output, call.cache_read, call.cache_write);
        telemetry.cost(&served, cost);
    }
}

/// Send what is waiting before the process ends. Returns at once when telemetry
/// never started.
pub async fn flush() {
    if let Some(Some(telemetry)) = GLOBAL.get() {
        telemetry.flush(LAST_ITEMS_WAIT).await;
    }
}

/// A turn that is still running.
struct Turn {
    trace: TraceId,
    id: SpanId,
    parent: Option<SpanId>,
    start: SystemTime,
    /// When its newest call ended, the end of a turn that never reported one.
    last: SystemTime,
    model: Option<String>,
    input_tokens: u64,
    output_tokens: u64,
}

impl Turn {
    /// What its span and its metric both say.
    fn attributes(&self) -> Attributes {
        let mut attributes = vec![
            ("gen_ai.operation.name", json!("invoke_agent")),
            ("gen_ai.agent.name", json!(AGENT)),
        ];
        if self.parent.is_none() {
            attributes.push(("gen_ai.agent.invocation.root", json!(true)));
        }
        if let Some(model) = &self.model {
            attributes.push(("gen_ai.request.model", json!(model)));
        }
        attributes
    }
}

/// What answered a model call.
struct Served {
    provider: String,
    model: String,
    /// Whether its input tokens count the cached ones too, when it says so.
    inclusive: Option<bool>,
}

impl Served {
    fn by(provider: &dyn Provider) -> Self {
        Self {
            provider: provider.name().to_ascii_lowercase(),
            model: provider.model(),
            inclusive: provider.usage_is_inclusive(),
        }
    }

    /// What the span and the metrics of a call both say.
    fn attributes(&self) -> Attributes {
        vec![
            ("gen_ai.operation.name", json!("chat")),
            ("gen_ai.provider.name", json!(self.provider)),
            ("gen_ai.request.model", json!(self.model)),
        ]
    }
}

/// How a model call ended.
#[derive(Debug, Default, PartialEq, Eq)]
struct ModelCall {
    error: Option<&'static str>,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    stop_reason: Option<String>,
}

impl ModelCall {
    /// `None` for a phase in the middle of a call.
    fn ended(phase: &str, fields: &[(&str, String)]) -> Option<Self> {
        let error = match phase {
            "stream_complete" => None,
            "stream_cancelled" => Some("cancelled"),
            "stream_error_retry_after_compaction" | "stream_event_retry_after_compaction" => Some("context_overflow"),
            "stream_error" | "stream_event_error" => Some("provider_error"),
            _ => return None,
        };
        let field = |name: &str| {
            fields
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.as_str())
        };
        let tokens = |name: &str| field(name).map_or(0, |value| value.parse().unwrap_or(0));
        Some(Self {
            error,
            input: tokens("input_tokens"),
            output: tokens("output_tokens"),
            cache_read: tokens("cache_read"),
            cache_write: tokens("cache_write"),
            stop_reason: field("stop_reason")
                .filter(|reason| *reason != "none")
                .map(str::to_string),
        })
    }
}

struct Telemetry {
    /// The running turn of each session.
    turns: Mutex<HashMap<String, Turn>>,
    spans: Option<Exporter<Spans>>,
    metrics: Option<Exporter<Metrics>>,
    events: Option<Exporter<Events>>,
}

impl Telemetry {
    /// Read the settings through `var`. Runs on the caller's Tokio runtime.
    fn start(var: impl Fn(&str) -> Option<String>) -> Self {
        fn exporter<B: Batch>(
            var: &impl Fn(&str) -> Option<String>,
            resource: &serde_json::Value,
            batch: B,
        ) -> Option<Exporter<B>> {
            let target = Target::from_env(&B::SIGNAL, var)?;
            Some(Exporter::start(target, resource.clone(), batch))
        }
        let resource = export::resource(&var);
        Self {
            turns: Mutex::default(),
            spans: exporter(&var, &resource, Spans::default()),
            metrics: exporter(&var, &resource, Metrics::from_env(&var)),
            events: exporter(&var, &resource, Events::default()),
        }
    }

    async fn flush(&self, limit: Duration) {
        async fn last<B: Batch>(exporter: Option<&Exporter<B>>, limit: Duration) {
            if let Some(exporter) = exporter {
                exporter.flush(limit).await;
            }
        }
        tokio::join!(
            last(self.spans.as_ref(), limit),
            last(self.metrics.as_ref(), limit),
            last(self.events.as_ref(), limit),
        );
    }

    fn turns(&self) -> MutexGuard<'_, HashMap<String, Turn>> {
        self.turns.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn span(&self, span: Span) {
        if let Some(spans) = &self.spans {
            spans.send(span);
        }
    }

    fn measure(&self, instrument: &'static Instrument, value: f64, attributes: Attributes) {
        if let Some(metrics) = &self.metrics {
            metrics.send(Measurement {
                instrument,
                value,
                attributes,
            });
        }
    }

    fn time(&self, instrument: &'static Instrument, elapsed: Duration, about: (Attributes, Option<&'static str>)) {
        let (mut attributes, error) = about;
        if let Some(error) = error {
            attributes.push(("error.type", json!(error)));
        }
        self.measure(instrument, elapsed.as_secs_f64(), attributes);
    }

    /// Add to a total. Nothing used is nothing to say.
    fn count(&self, instrument: &'static Instrument, more: u64, attributes: Attributes) {
        if more > 0 {
            self.measure(instrument, more as f64, attributes);
        }
    }

    fn event(&self, session: &str, name: &'static str, warning: bool, about: Attributes) {
        let Some(events) = &self.events else { return };
        let mut attributes = vec![("gen_ai.conversation.id", json!(session))];
        attributes.extend(about);
        events.send(Event {
            name,
            time: SystemTime::now(),
            warning,
            turn: self.turns().get(session).map(|turn| (turn.trace, turn.id)),
            attributes,
        });
    }

    fn session_lifecycle(&self, session: &str, event_name: &str, source: &str) {
        let about = vec![("horon.session.source", json!(source))];
        if event_name == "session_start" {
            self.count(&metrics::SESSIONS, 1, about.clone());
            self.event(session, "horon.session.start", false, about);
        } else {
            self.event(session, "horon.session.end", false, about);
        }
    }

    fn turn_started(&self, session: &str, parent: Option<&str>) {
        let now = SystemTime::now();
        let mut turns = self.turns();
        let parent = parent.and_then(|parent| turns.get(parent));
        let turn = Turn {
            trace: parent.map_or_else(new_trace, |parent| parent.trace),
            id: new_span(),
            parent: parent.map(|parent| parent.id),
            start: now,
            last: now,
            model: None,
            input_tokens: 0,
            output_tokens: 0,
        };
        let left = turns.insert(session.to_string(), turn);
        drop(turns);
        // A turn whose task was dropped reports no end.
        if let Some(left) = left {
            let end = left.last;
            self.close(session, left, end, Some("cancelled"));
        }
    }

    fn turn_ended(&self, session: &str, ok: bool) {
        let turn = self.turns().remove(session);
        if let Some(turn) = turn {
            let error = (!ok).then_some("turn_failed");
            self.close(session, turn, SystemTime::now(), error);
        }
    }

    fn close(&self, session: &str, turn: Turn, end: SystemTime, error: Option<&'static str>) {
        let mut attributes = turn.attributes();
        // Nothing, when the system clock was set back meanwhile.
        let elapsed = end.duration_since(turn.start).unwrap_or(Duration::ZERO);
        self.time(&metrics::TURN_TIME, elapsed, (attributes.clone(), error));
        attributes.push(("gen_ai.conversation.id", json!(session)));
        if turn.input_tokens + turn.output_tokens > 0 {
            attributes.push(("gen_ai.usage.input_tokens", json!(turn.input_tokens)));
            attributes.push(("gen_ai.usage.output_tokens", json!(turn.output_tokens)));
        }
        self.span(Span {
            trace: turn.trace,
            id: turn.id,
            parent: turn.parent,
            name: format!("invoke_agent {AGENT}"),
            client: false,
            start: turn.start,
            end,
            attributes,
            error,
        });
    }

    fn tool_finished(&self, session: &str, call: &str, tool: &str, ok: bool, elapsed: Duration) {
        let mut attributes = vec![
            ("gen_ai.tool.name", json!(tool)),
            ("gen_ai.tool.type", json!("function")),
            ("gen_ai.agent.name", json!(AGENT)),
        ];
        let error = (!ok).then_some("tool_error");
        self.time(&metrics::TOOL_TIME, elapsed, (attributes.clone(), error));
        attributes.extend([
            ("gen_ai.operation.name", json!("execute_tool")),
            ("gen_ai.tool.call.id", json!(call)),
            ("gen_ai.conversation.id", json!(session)),
        ]);
        let name = format!("execute_tool {tool}");
        self.call(session, (name, false), elapsed, (attributes, error), |_| {});
    }

    fn model_call(&self, session: &str, served: &Served, call: &ModelCall, elapsed: Duration) {
        // The conventions count cached tokens as input; some providers do not.
        let input = crate::compaction::effective_context_tokens_from_usage_with(
            &served.provider,
            served.inclusive,
            call.input,
            Some(call.cache_read),
            Some(call.cache_write),
        );
        let mut attributes = served.attributes();
        self.time(&metrics::MODEL_TIME, elapsed, (attributes.clone(), call.error));
        let mut used = attributes.clone();
        // No provider says which of the tokens were text.
        used.push(("gen_ai.token.modality", json!("unknown")));
        if let Some(error) = call.error {
            used.push(("error.type", json!(error)));
        }
        attributes.push(("gen_ai.request.stream", json!(true)));
        attributes.push(("gen_ai.conversation.id", json!(session)));
        for (instrument, name, tokens) in [
            (&metrics::INPUT, "gen_ai.usage.input_tokens", input),
            (&metrics::OUTPUT, "gen_ai.usage.output_tokens", call.output),
            (
                &metrics::CACHE_READ,
                "gen_ai.usage.cache_read.input_tokens",
                call.cache_read,
            ),
            (
                &metrics::CACHE_WRITE,
                "gen_ai.usage.cache_write.input_tokens",
                call.cache_write,
            ),
        ] {
            if tokens > 0 {
                self.count(instrument, tokens, used.clone());
                attributes.push((name, json!(tokens)));
            }
        }
        if let Some(reason) = &call.stop_reason {
            attributes.push(("gen_ai.response.finish_reasons", json!([reason])));
        }
        let name = format!("chat {}", served.model);
        self.call(session, (name, true), elapsed, (attributes, call.error), |turn| {
            turn.model = Some(served.model.clone());
            turn.input_tokens += input;
            turn.output_tokens += call.output;
        });
    }

    /// What a call cost at list price, when its route is billed by the token.
    fn cost(&self, served: &Served, usd: Option<f64>) {
        if let Some(usd) = usd.filter(|usd| *usd > 0.0) {
            self.measure(&metrics::COST, usd, served.attributes());
        }
    }

    /// Record a call of the session's running turn. One outside a turn, such as
    /// a tool a client runs by hand, belongs to no trace.
    fn call(
        &self,
        session: &str,
        (name, client): (String, bool),
        elapsed: Duration,
        (attributes, error): (Attributes, Option<&'static str>),
        count: impl FnOnce(&mut Turn),
    ) {
        let end = SystemTime::now();
        let mut turns = self.turns();
        let Some(turn) = turns.get_mut(session) else { return };
        turn.last = end;
        count(turn);
        let (trace, parent) = (turn.trace, turn.id);
        drop(turns);
        self.span(Span {
            trace,
            id: new_span(),
            parent: Some(parent),
            name,
            client,
            start: end.checked_sub(elapsed).unwrap_or(end),
            end,
            attributes,
            error,
        });
    }
}

fn new_trace() -> TraceId {
    uuid::Uuid::new_v4().into_bytes()
}

fn new_span() -> SpanId {
    let [a, b, c, d, e, f, g, h, ..] = uuid::Uuid::new_v4().into_bytes();
    [a, b, c, d, e, f, g, h]
}

#[cfg(test)]
mod tests;
