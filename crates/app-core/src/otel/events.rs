//! Events: what happened to a session that is no work of its own, as log records.

use std::time::SystemTime;

use serde_json::{Value, json};

use super::export::{Attributes, Batch, Signal, attributes, hex, nanos};
use super::spans::{SpanId, TraceId};

#[derive(Debug)]
pub(super) struct Event {
    pub name: &'static str,
    pub time: SystemTime,
    /// Whether somebody may want to look at it.
    pub warning: bool,
    /// The turn it happened in.
    pub turn: Option<(TraceId, SpanId)>,
    pub attributes: Attributes,
}

#[derive(Default)]
pub(super) struct Events(Vec<Event>);

impl Batch for Events {
    type Item = Event;
    const SIGNAL: Signal = Signal {
        variable: "LOGS",
        path: "v1/logs",
        levels: ["resourceLogs", "scopeLogs", "logRecords"],
        items: "events",
        full: 512,
        interval: ("OTEL_BLRP_SCHEDULE_DELAY", 1_000),
    };

    fn add(&mut self, event: Event) {
        self.0.push(event);
    }

    fn waiting(&self) -> usize {
        self.0.len()
    }

    fn take(&mut self) -> Vec<Value> {
        self.0.drain(..).map(encode).collect()
    }
}

fn encode(event: Event) -> Value {
    // Numbers of `SeverityNumber`.
    let (number, text) = if event.warning { (13, "WARN") } else { (9, "INFO") };
    let time = nanos(event.time);
    let mut encoded = json!({
        "timeUnixNano": time,
        "observedTimeUnixNano": time,
        "severityNumber": number,
        "severityText": text,
        "eventName": event.name,
        // A backend older than event names shows the body.
        "body": {"stringValue": event.name},
        "attributes": attributes(&event.attributes),
    });
    if let Some((trace, span)) = &event.turn {
        encoded["traceId"] = json!(hex(trace));
        encoded["spanId"] = json!(hex(span));
    }
    encoded
}
