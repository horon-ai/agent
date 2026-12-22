//! Sending spans: OTLP over HTTP with JSON bodies.
//!
//! A task of its own collects spans and posts them in batches. What the
//! collector refuses for now is sent again a few times; what it refuses for good
//! is dropped, as the protocol asks. Memory is bounded by the queue and the one
//! batch in flight, however long the collector is away.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::StatusCode;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, RETRY_AFTER};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use super::Span;
use crate::logging;

/// Spans that may wait. The numbers are the defaults of OpenTelemetry's own
/// batch processor.
const WAITING: usize = 2048;
const BATCH: usize = 512;
const DELAY: Duration = Duration::from_secs(5);
const TIMEOUT: Duration = Duration::from_secs(10);
/// Tries after the first one, a second apart and then twice as long each time.
const RETRIES: u32 = 4;
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// Where spans go and what they say about this process.
#[derive(Debug)]
pub(super) struct Target {
    url: String,
    headers: HeaderMap,
    resource: Vec<(String, String)>,
    timeout: Duration,
}

impl Target {
    /// Read OpenTelemetry's standard variables through `var`.
    pub(super) fn from_env(var: impl Fn(&str) -> Option<String>) -> Self {
        let set = |name: &str| {
            var(name)
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        // A variable for traces alone wins over the one for every signal.
        let either = |name: &str| {
            set(&format!("OTEL_EXPORTER_OTLP_TRACES_{name}")).or_else(|| set(&format!("OTEL_EXPORTER_OTLP_{name}")))
        };
        let url = set("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT").unwrap_or_else(|| {
            let base = set("OTEL_EXPORTER_OTLP_ENDPOINT").unwrap_or_else(|| "http://localhost:4318".to_string());
            format!("{}/v1/traces", base.trim_end_matches('/'))
        });
        if either("PROTOCOL").as_deref() == Some("grpc") {
            logging::warn("OpenTelemetry: spans are sent over HTTP, not gRPC; name the collector's HTTP port (4318)");
        }
        let mut headers = HeaderMap::new();
        for (name, value) in either("HEADERS").iter().flat_map(|text| pairs(text)) {
            match (HeaderName::try_from(name.as_str()), HeaderValue::try_from(value)) {
                (Ok(key), Ok(mut value)) => {
                    value.set_sensitive(true);
                    headers.insert(key, value);
                }
                _ => logging::warn(&format!(
                    "OpenTelemetry: the header {name:?} is not valid and is left out"
                )),
            }
        }
        let mut resource = set("OTEL_RESOURCE_ATTRIBUTES").map_or_else(Vec::new, |text| pairs(&text));
        let mut put = |name: &str, value: String| {
            resource.retain(|(key, _)| key != name);
            resource.push((name.to_string(), value));
        };
        put("service.version", horon_agent_build_meta::version().to_string());
        if let Some(name) = set("OTEL_SERVICE_NAME") {
            put("service.name", name);
        } else if !resource.iter().any(|(key, _)| key == "service.name") {
            resource.push(("service.name".to_string(), "horon-agent".to_string()));
        }
        let timeout = match either("TIMEOUT").map(|value| value.parse()) {
            Some(Ok(milliseconds)) => Duration::from_millis(milliseconds),
            Some(Err(_)) => {
                logging::warn("OpenTelemetry: the timeout is a number of milliseconds; the default is used");
                TIMEOUT
            }
            None => TIMEOUT,
        };
        Self {
            url,
            headers,
            resource,
            timeout,
        }
    }

    fn client(&self) -> reqwest::Result<reqwest::Client> {
        // A redirect would carry the headers, which often hold a key, to a host
        // nobody named.
        let builder = horon_agent_provider_core::http_tls::with_platform_tls(reqwest::Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(self.timeout);
        // A collector on this machine is not behind the machine's proxy.
        let builder = if is_local(&self.url) {
            builder.no_proxy()
        } else {
            builder
        };
        builder.build()
    }
}

fn is_local(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| match url.host() {
        Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    })
}

/// `a=1,b=two%20words`. An entry that is not one is left out, the others stay.
fn pairs(text: &str) -> Vec<(String, String)> {
    let pair = |entry: &str| {
        let (key, value) = entry.split_once('=')?;
        let Ok(value) = urlencoding::decode(value.trim()) else {
            return None;
        };
        Some((key.trim().to_string(), value.into_owned())).filter(|(key, _)| !key.is_empty())
    };
    text.split(',').filter_map(pair).collect()
}

enum Message {
    Span(Box<Span>),
    /// Send what there is, then answer.
    Flush(oneshot::Sender<()>),
}

pub(super) struct Exporter {
    queue: mpsc::Sender<Message>,
    /// Whether the log already says that spans are lost.
    losing: AtomicBool,
}

impl Exporter {
    pub(super) fn start(target: Target) -> Self {
        let (queue, inbox) = mpsc::channel(WAITING);
        tokio::spawn(run(target, inbox));
        Self {
            queue,
            losing: AtomicBool::new(false),
        }
    }

    pub(super) fn send(&self, span: Span) {
        let sent = self.queue.try_send(Message::Span(Box::new(span)));
        if sent.is_err() && !self.losing.swap(true, Ordering::Relaxed) {
            logging::warn("OpenTelemetry: spans are dropped, the collector does not take them fast enough");
        }
    }

    pub(super) async fn flush(&self, limit: Duration) {
        let (done, sent) = oneshot::channel();
        let all = async { self.queue.send(Message::Flush(done)).await.is_ok() && sent.await.is_ok() };
        if !matches!(tokio::time::timeout(limit, all).await, Ok(true)) {
            logging::warn("OpenTelemetry: the last spans were not sent in time");
        }
    }
}

async fn run(target: Target, mut inbox: mpsc::Receiver<Message>) {
    let client = match target.client() {
        Ok(client) => client,
        Err(error) => {
            logging::warn(&format!("OpenTelemetry: no spans are sent: {error}"));
            return;
        }
    };
    let mut batch: Vec<Span> = Vec::new();
    let mut due = Instant::now();
    loop {
        let message = if batch.is_empty() {
            inbox.recv().await
        } else {
            match tokio::time::timeout_at(due, inbox.recv()).await {
                Ok(message) => message,
                Err(_) => {
                    deliver(&client, &target, &mut batch, RETRIES).await;
                    continue;
                }
            }
        };
        match message {
            Some(Message::Span(span)) => {
                if batch.is_empty() {
                    due = Instant::now() + DELAY;
                }
                batch.push(*span);
                if batch.len() >= BATCH {
                    deliver(&client, &target, &mut batch, RETRIES).await;
                }
            }
            Some(Message::Flush(done)) => {
                // The process is ending: one try, no waiting for a better time.
                deliver(&client, &target, &mut batch, 0).await;
                if done.send(()).is_err() {
                    return;
                }
            }
            None => return deliver(&client, &target, &mut batch, 0).await,
        }
    }
}

async fn deliver(client: &reqwest::Client, target: &Target, batch: &mut Vec<Span>, retries: u32) {
    if batch.is_empty() {
        return;
    }
    let spans = batch.len();
    let body = encode(&target.resource, batch).to_string();
    batch.clear();
    let mut pause = Duration::from_secs(1);
    for retry in 0..=retries {
        let refused = match post(client, target, body.clone()).await {
            Ok(()) => return,
            Err(refused) => refused,
        };
        let Some(wait) = refused.again.filter(|_| retry < retries) else {
            logging::warn(&format!("OpenTelemetry: {spans} spans were not sent: {}", refused.why));
            return;
        };
        tokio::time::sleep(wait.unwrap_or(pause).min(LONGEST_WAIT)).await;
        pause *= 2;
    }
}

struct Refused {
    why: String,
    /// Whether to try again, and after how long when the collector said so.
    again: Option<Option<Duration>>,
}

async fn post(client: &reqwest::Client, target: &Target, body: String) -> Result<(), Refused> {
    let request = client
        .post(&target.url)
        .headers(target.headers.clone())
        .header(CONTENT_TYPE, "application/json")
        .body(body);
    let response = request.send().await.map_err(|error| Refused {
        again: (!error.is_builder()).then_some(None),
        why: error.without_url().to_string(),
    })?;
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    let for_now = matches!(
        status,
        StatusCode::REQUEST_TIMEOUT
            | StatusCode::TOO_MANY_REQUESTS
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
    );
    let seconds = response
        .headers()
        .get(RETRY_AFTER)
        .map(|value| value.to_str().map(str::parse));
    let after = match seconds {
        Some(Ok(Ok(seconds))) => Some(Duration::from_secs(seconds)),
        // Absent, or a date: the pause this side would take anyway.
        _ => None,
    };
    Err(Refused {
        why: format!("the collector answered {status}"),
        again: for_now.then_some(after),
    })
}

fn encode(resource: &[(String, String)], spans: &[Span]) -> Value {
    let resource: Vec<Value> = resource
        .iter()
        .map(|(key, value)| attribute(key, &json!(value)))
        .collect();
    let spans: Vec<Value> = spans.iter().map(encode_span).collect();
    json!({"resourceSpans": [{
        "resource": {"attributes": resource},
        "scopeSpans": [{
            "scope": {"name": "horon-agent", "version": horon_agent_build_meta::version()},
            "spans": spans,
        }],
    }]})
}

fn encode_span(span: &Span) -> Value {
    // Numbers of `Span.SpanKind` and `Status.StatusCode`; names are not allowed.
    const INTERNAL: u8 = 1;
    const CLIENT: u8 = 3;
    const ERROR: u8 = 2;
    let mut attributes: Vec<Value> = span
        .attributes
        .iter()
        .map(|(key, value)| attribute(key, value))
        .collect();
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
        attributes.push(attribute("error.type", &json!(error)));
        encoded["status"] = json!({"code": ERROR});
    }
    encoded["attributes"] = json!(attributes);
    encoded
}

fn attribute(key: &str, value: &Value) -> Value {
    json!({"key": key, "value": any_value(value)})
}

fn any_value(value: &Value) -> Value {
    match value {
        Value::Bool(value) => json!({"boolValue": value}),
        // 64-bit numbers are strings in the JSON form.
        Value::Number(value) => json!({"intValue": value.to_string()}),
        Value::Array(values) => json!({"arrayValue": {"values": values.iter().map(any_value).collect::<Vec<_>>()}}),
        Value::String(value) => json!({"stringValue": value}),
        other => json!({"stringValue": other.to_string()}),
    }
}

fn nanos(time: SystemTime) -> String {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos())
        .to_string()
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
            let written = write!(text, "{byte:02x}");
            debug_assert!(written.is_ok(), "a string takes any text");
            text
        })
}
