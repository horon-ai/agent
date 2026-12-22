//! Sending telemetry: OTLP over HTTP with JSON bodies.
//!
//! Each signal has a task of its own that collects items and posts them
//! together. What the collector refuses for now is sent again a few times; what
//! it refuses for good is dropped, as the protocol asks. Memory is bounded by the
//! queue and the one request in flight, however long the collector is away.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::StatusCode;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, RETRY_AFTER};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use crate::logging;

/// Items that may wait, the default of OpenTelemetry's own batch processor.
const WAITING: usize = 2048;
const TIMEOUT: Duration = Duration::from_secs(10);
/// Tries after the first one, a second apart and then twice as long each time.
const RETRIES: u32 = 4;
const LONGEST_WAIT: Duration = Duration::from_secs(30);

pub(super) type Attributes = Vec<(&'static str, Value)>;

/// One kind of telemetry, as the protocol and its variables name it.
pub(super) struct Signal {
    /// `TRACES` in `OTEL_TRACES_EXPORTER`.
    pub variable: &'static str,
    pub path: &'static str,
    /// The three levels of a request body.
    pub levels: [&'static str; 3],
    /// What a log line calls its items.
    pub items: &'static str,
    /// Items that are sent without waiting for more.
    pub full: usize,
    /// How long the first item waits for others: the variable and its default in
    /// milliseconds.
    pub interval: (&'static str, u64),
}

/// What a signal collects between two requests.
pub(super) trait Batch: Send + 'static {
    type Item: Send + 'static;
    const SIGNAL: Signal;
    fn add(&mut self, item: Self::Item);
    /// How many items no request has carried yet.
    fn waiting(&self) -> usize;
    /// What a request says now. Nothing waits after it.
    fn take(&mut self) -> Vec<Value>;
}

/// Where a signal goes and how often.
#[derive(Debug)]
pub(super) struct Target {
    url: String,
    headers: HeaderMap,
    timeout: Duration,
    interval: Duration,
}

impl Target {
    /// Read OpenTelemetry's standard variables through `var`. `None` when they
    /// turn the signal off.
    pub(super) fn from_env(signal: &Signal, var: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let set = |name: &str| setting(&var, name);
        // A variable for one signal wins over the one for all of them.
        let either = |name: &str| {
            set(&format!("OTEL_EXPORTER_OTLP_{}_{name}", signal.variable))
                .or_else(|| set(&format!("OTEL_EXPORTER_OTLP_{name}")))
        };
        let exporter = format!("OTEL_{}_EXPORTER", signal.variable);
        if let Some(chosen) = set(&exporter)
            && !chosen.split(',').any(|name| name.trim().eq_ignore_ascii_case("otlp"))
        {
            if !chosen.eq_ignore_ascii_case("none") {
                logging::warn(&format!(
                    "OpenTelemetry: no {} are sent, {exporter} names {chosen:?} and only otlp is supported",
                    signal.items
                ));
            }
            return None;
        }
        let url = set(&format!("OTEL_EXPORTER_OTLP_{}_ENDPOINT", signal.variable)).unwrap_or_else(|| {
            let base = set("OTEL_EXPORTER_OTLP_ENDPOINT").unwrap_or_else(|| "http://localhost:4318".to_string());
            format!("{}/{}", base.trim_end_matches('/'), signal.path)
        });
        if either("PROTOCOL").as_deref() == Some("grpc") {
            logging::warn(&format!(
                "OpenTelemetry: {} are sent over HTTP, not gRPC; name the collector's HTTP port (4318)",
                signal.items
            ));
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
        let milliseconds = |value: Option<String>, default: Duration| match value.map(|value| value.parse()) {
            Some(Ok(milliseconds)) => Duration::from_millis(milliseconds),
            Some(Err(_)) => {
                logging::warn("OpenTelemetry: times are numbers of milliseconds; the default is used");
                default
            }
            None => default,
        };
        let (interval, default) = signal.interval;
        Some(Self {
            url,
            headers,
            timeout: milliseconds(either("TIMEOUT"), TIMEOUT),
            interval: milliseconds(set(interval), Duration::from_millis(default)),
        })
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

/// A variable that says something.
pub(super) fn setting(var: &impl Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    var(name)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn is_local(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| match url.host() {
        Some(url::Host::Domain(name)) => name.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    })
}

/// What every item says about this process.
pub(super) fn resource(var: &impl Fn(&str) -> Option<String>) -> Value {
    let mut labels = setting(var, "OTEL_RESOURCE_ATTRIBUTES").map_or_else(Vec::new, |text| pairs(&text));
    let mut put = |name: &str, value: String, always: bool| {
        if always {
            labels.retain(|(key, _)| key != name);
        }
        if !labels.iter().any(|(key, _)| key == name) {
            labels.push((name.to_string(), value));
        }
    };
    put("service.version", horon_agent_build_meta::version().to_string(), true);
    let name = setting(var, "OTEL_SERVICE_NAME");
    let named = name.is_some();
    put("service.name", name.unwrap_or_else(|| "horon-agent".to_string()), named);
    // Totals of two processes must not be taken for one that jumps back and forth.
    put("service.instance.id", uuid::Uuid::new_v4().to_string(), false);
    let labels = labels.iter().map(|(key, value)| attribute(key, &json!(value)));
    json!({"attributes": labels.collect::<Vec<_>>()})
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

enum Message<T> {
    Item(Box<T>),
    /// Send what there is, then answer.
    Flush(oneshot::Sender<()>),
}

pub(super) struct Exporter<B: Batch> {
    queue: mpsc::Sender<Message<B::Item>>,
    /// Whether the log already says that items are lost.
    losing: AtomicBool,
}

impl<B: Batch> Exporter<B> {
    pub(super) fn start(target: Target, resource: Value, batch: B) -> Self {
        let (queue, inbox) = mpsc::channel(WAITING);
        tokio::spawn(run(target, resource, batch, inbox));
        Self {
            queue,
            losing: AtomicBool::new(false),
        }
    }

    pub(super) fn send(&self, item: B::Item) {
        let sent = self.queue.try_send(Message::Item(Box::new(item)));
        if sent.is_err() && !self.losing.swap(true, Ordering::Relaxed) {
            logging::warn(&format!(
                "OpenTelemetry: {} are dropped, the collector does not take them fast enough",
                B::SIGNAL.items
            ));
        }
    }

    pub(super) async fn flush(&self, limit: Duration) {
        let (done, sent) = oneshot::channel();
        let all = async { self.queue.send(Message::Flush(done)).await.is_ok() && sent.await.is_ok() };
        if !matches!(tokio::time::timeout(limit, all).await, Ok(true)) {
            logging::warn(&format!(
                "OpenTelemetry: the last {} were not sent in time",
                B::SIGNAL.items
            ));
        }
    }
}

async fn run<B: Batch>(target: Target, resource: Value, mut batch: B, mut inbox: mpsc::Receiver<Message<B::Item>>) {
    let client = match target.client() {
        Ok(client) => client,
        Err(error) => {
            logging::warn(&format!("OpenTelemetry: no {} are sent: {error}", B::SIGNAL.items));
            return;
        }
    };
    let mut courier = Courier {
        client,
        target,
        resource,
        said: None,
    };
    let mut due = Instant::now();
    loop {
        let message = if batch.waiting() == 0 {
            inbox.recv().await
        } else {
            match tokio::time::timeout_at(due, inbox.recv()).await {
                Ok(message) => message,
                Err(_) => {
                    courier.deliver(&mut batch, RETRIES).await;
                    continue;
                }
            }
        };
        match message {
            Some(Message::Item(item)) => {
                if batch.waiting() == 0 {
                    due = Instant::now() + courier.target.interval;
                }
                batch.add(*item);
                if batch.waiting() >= B::SIGNAL.full {
                    courier.deliver(&mut batch, RETRIES).await;
                }
            }
            Some(Message::Flush(done)) => {
                // The process is ending: one try, no waiting for a better time.
                courier.deliver(&mut batch, 0).await;
                if done.send(()).is_err() {
                    return;
                }
            }
            None => return courier.deliver(&mut batch, 0).await,
        }
    }
}

struct Courier {
    client: reqwest::Client,
    target: Target,
    resource: Value,
    /// Why the last request failed, which the log says once and not every time.
    said: Option<String>,
}

impl Courier {
    async fn deliver<B: Batch>(&mut self, batch: &mut B, retries: u32) {
        if batch.waiting() == 0 {
            return;
        }
        let [resources, scopes, items] = B::SIGNAL.levels;
        let body = json!({resources: [{
            "resource": self.resource,
            scopes: [{
                "scope": {"name": "horon-agent", "version": horon_agent_build_meta::version()},
                items: batch.take(),
            }],
        }]})
        .to_string();
        let mut pause = Duration::from_secs(1);
        for retry in 0..=retries {
            let refused = match self.post(body.clone()).await {
                Ok(()) => {
                    self.said = None;
                    return;
                }
                Err(refused) => refused,
            };
            let Some(wait) = refused.again.filter(|_| retry < retries) else {
                if self.said.as_ref() != Some(&refused.why) {
                    logging::warn(&format!(
                        "OpenTelemetry: {} were not sent: {}",
                        B::SIGNAL.items,
                        refused.why
                    ));
                    self.said = Some(refused.why);
                }
                return;
            };
            tokio::time::sleep(wait.unwrap_or(pause).min(LONGEST_WAIT)).await;
            pause *= 2;
        }
    }

    async fn post(&self, body: String) -> Result<(), Refused> {
        let request = self
            .client
            .post(&self.target.url)
            .headers(self.target.headers.clone())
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
}

struct Refused {
    why: String,
    /// Whether to try again, and after how long when the collector said so.
    again: Option<Option<Duration>>,
}

pub(super) fn attributes(list: &[(&'static str, Value)]) -> Vec<Value> {
    list.iter().map(|(key, value)| attribute(key, value)).collect()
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

pub(super) fn nanos(time: SystemTime) -> String {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos())
        .to_string()
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut text, byte| {
            let written = write!(text, "{byte:02x}");
            debug_assert!(written.is_ok(), "a string takes any text");
            text
        })
}
