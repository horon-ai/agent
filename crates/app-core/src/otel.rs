//! OpenTelemetry traces of what the agent does, on with `[features] otel`.
//!
//! One turn is one trace: a span for the turn, and under it one for every model
//! call and every tool call. A child agent's turn hangs under the turn that
//! started it. Names and attributes follow the OpenTelemetry conventions for
//! generative AI, so a backend that knows them shows models, tokens and tools
//! without any setup.
//!
//! A span says what ran, how long it took, how many tokens it used and whether
//! it failed. It never carries a prompt, an answer, a tool's input or result,
//! nor the text of an error, which can quote any of them.
//!
//! Recording never waits: a span goes into a bounded queue that [`export`]
//! empties, and a collector that is slow or gone costs spans, not turns.

mod export;

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use crate::agent::Agent;
use crate::provider::Provider;
use export::{Exporter, Target};

/// The agent's name in its spans.
const AGENT: &str = "horon";
/// How long a process that ends waits for its last spans to leave.
const LAST_SPANS_WAIT: Duration = Duration::from_secs(3);

static GLOBAL: OnceLock<Option<Telemetry>> = OnceLock::new();

fn global() -> Option<&'static Telemetry> {
    GLOBAL
        .get_or_init(|| {
            let on = crate::config::config().features.otel;
            on.then(|| Telemetry::start(Target::from_env(|name| std::env::var(name).into_iter().next())))
        })
        .as_ref()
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

/// A model call reached `phase`. The phases and their fields are the ones the
/// log records, so the two can never tell different stories.
pub(crate) fn model_phase(agent: &Agent, phase: &str, elapsed: Duration, fields: &[(&str, String)]) {
    if let Some(telemetry) = global()
        && let Some(call) = ModelCall::ended(phase, fields)
    {
        let served = Served::by(agent.provider_handle().as_ref());
        telemetry.model_call(agent.session_id(), &served, &call, elapsed);
    }
}

/// Send what is waiting before the process ends. Returns at once when telemetry
/// never started.
pub async fn flush() {
    if let Some(Some(telemetry)) = GLOBAL.get() {
        telemetry.exporter.flush(LAST_SPANS_WAIT).await;
    }
}

type TraceId = [u8; 16];
type SpanId = [u8; 8];

/// One finished piece of work.
#[derive(Debug)]
struct Span {
    trace: TraceId,
    id: SpanId,
    parent: Option<SpanId>,
    name: String,
    /// Whether it waited for another service, which backends draw differently.
    client: bool,
    start: SystemTime,
    end: SystemTime,
    attributes: Vec<(&'static str, Value)>,
    /// The kind of failure.
    error: Option<&'static str>,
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
    fn span(self, session: &str, end: SystemTime, error: Option<&'static str>) -> Span {
        let mut attributes = vec![
            ("gen_ai.operation.name", json!("invoke_agent")),
            ("gen_ai.agent.name", json!(AGENT)),
            ("gen_ai.conversation.id", json!(session)),
        ];
        if self.parent.is_none() {
            attributes.push(("gen_ai.agent.invocation.root", json!(true)));
        }
        if let Some(model) = self.model {
            attributes.push(("gen_ai.request.model", json!(model)));
        }
        if self.input_tokens + self.output_tokens > 0 {
            attributes.push(("gen_ai.usage.input_tokens", json!(self.input_tokens)));
            attributes.push(("gen_ai.usage.output_tokens", json!(self.output_tokens)));
        }
        Span {
            trace: self.trace,
            id: self.id,
            parent: self.parent,
            name: format!("invoke_agent {AGENT}"),
            client: false,
            start: self.start,
            end,
            attributes,
            error,
        }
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
    exporter: Exporter,
}

impl Telemetry {
    /// Runs on the caller's Tokio runtime.
    fn start(target: Target) -> Self {
        Self {
            turns: Mutex::default(),
            exporter: Exporter::start(target),
        }
    }

    fn turns(&self) -> MutexGuard<'_, HashMap<String, Turn>> {
        self.turns.lock().unwrap_or_else(PoisonError::into_inner)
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
            self.exporter.send(left.span(session, end, Some("cancelled")));
        }
    }

    fn turn_ended(&self, session: &str, ok: bool) {
        let turn = self.turns().remove(session);
        if let Some(turn) = turn {
            let error = (!ok).then_some("turn_failed");
            self.exporter.send(turn.span(session, SystemTime::now(), error));
        }
    }

    fn tool_finished(&self, session: &str, call: &str, tool: &str, ok: bool, elapsed: Duration) {
        let attributes = vec![
            ("gen_ai.operation.name", json!("execute_tool")),
            ("gen_ai.tool.name", json!(tool)),
            ("gen_ai.tool.call.id", json!(call)),
            ("gen_ai.tool.type", json!("function")),
            ("gen_ai.agent.name", json!(AGENT)),
            ("gen_ai.conversation.id", json!(session)),
        ];
        let error = (!ok).then_some("tool_error");
        self.call(
            session,
            format!("execute_tool {tool}"),
            false,
            elapsed,
            attributes,
            error,
            |_| {},
        );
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
        let mut attributes = vec![
            ("gen_ai.operation.name", json!("chat")),
            ("gen_ai.provider.name", json!(served.provider)),
            ("gen_ai.request.model", json!(served.model)),
            ("gen_ai.request.stream", json!(true)),
            ("gen_ai.conversation.id", json!(session)),
        ];
        for (name, tokens) in [
            ("gen_ai.usage.input_tokens", input),
            ("gen_ai.usage.output_tokens", call.output),
            ("gen_ai.usage.cache_read.input_tokens", call.cache_read),
            ("gen_ai.usage.cache_write.input_tokens", call.cache_write),
        ] {
            if tokens > 0 {
                attributes.push((name, json!(tokens)));
            }
        }
        if let Some(reason) = &call.stop_reason {
            attributes.push(("gen_ai.response.finish_reasons", json!([reason])));
        }
        let name = format!("chat {}", served.model);
        self.call(session, name, true, elapsed, attributes, call.error, |turn| {
            turn.model = Some(served.model.clone());
            turn.input_tokens += input;
            turn.output_tokens += call.output;
        });
    }

    /// Record a call of the session's running turn. One outside a turn, such as
    /// a tool a client runs by hand, belongs to no trace.
    #[expect(clippy::too_many_arguments, reason = "a span's parts, named at both call sites")]
    fn call(
        &self,
        session: &str,
        name: String,
        client: bool,
        elapsed: Duration,
        attributes: Vec<(&'static str, Value)>,
        error: Option<&'static str>,
        count: impl FnOnce(&mut Turn),
    ) {
        let end = SystemTime::now();
        let mut turns = self.turns();
        let Some(turn) = turns.get_mut(session) else { return };
        turn.last = end;
        count(turn);
        let (trace, parent) = (turn.trace, turn.id);
        drop(turns);
        self.exporter.send(Span {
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
