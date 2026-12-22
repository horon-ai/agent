//! Spans, the pieces of a trace.

use std::time::SystemTime;

use serde_json::{Value, json};

use super::export::{Attributes, Batch, Signal, attributes, hex, nanos};

pub(super) type TraceId = [u8; 16];
pub(super) type SpanId = [u8; 8];

/// One finished piece of work.
#[derive(Debug)]
pub(super) struct Span {
    pub trace: TraceId,
    pub id: SpanId,
    pub parent: Option<SpanId>,
    pub name: String,
    /// Whether it waited for another service, which backends draw differently.
    pub client: bool,
    pub start: SystemTime,
    pub end: SystemTime,
    pub attributes: Attributes,
    /// The kind of failure.
    pub error: Option<&'static str>,
}

#[derive(Default)]
pub(super) struct Spans(Vec<Span>);

impl Batch for Spans {
    type Item = Span;
    const SIGNAL: Signal = Signal {
        variable: "TRACES",
        path: "v1/traces",
        levels: ["resourceSpans", "scopeSpans", "spans"],
        items: "spans",
        full: 512,
        interval: ("OTEL_BSP_SCHEDULE_DELAY", 5_000),
    };

    fn add(&mut self, span: Span) {
        self.0.push(span);
    }

    fn waiting(&self) -> usize {
        self.0.len()
    }

    fn take(&mut self) -> Vec<Value> {
        self.0.drain(..).map(encode).collect()
    }
}

fn encode(mut span: Span) -> Value {
    // Numbers of `Span.SpanKind` and `Status.StatusCode`; names are not allowed.
    const INTERNAL: u8 = 1;
    const CLIENT: u8 = 3;
    const ERROR: u8 = 2;
    let mut encoded = json!({
        "traceId": hex(&span.trace),
        "spanId": hex(&span.id),
        "name": span.name,
        "kind": if span.client { CLIENT } else { INTERNAL },
        "startTimeUnixNano": nanos(span.start),
        "endTimeUnixNano": nanos(span.end),
    });
    if let Some(parent) = &span.parent {
        encoded["parentSpanId"] = json!(hex(parent));
    }
    if let Some(error) = span.error {
        span.attributes.push(("error.type", json!(error)));
        encoded["status"] = json!({"code": ERROR});
    }
    encoded["attributes"] = json!(attributes(&span.attributes));
    encoded
}
