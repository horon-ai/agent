//! What a collector on this machine receives.

use super::*;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

/// One request: its line, its headers in lower case and its body.
struct Received {
    line: String,
    headers: HashMap<String, String>,
    body: Value,
}

impl Received {
    fn spans(&self) -> &Vec<Value> {
        self.items::<Spans>()
    }

    /// The items of the signal `B` sends.
    fn items<B: Batch>(&self) -> &Vec<Value> {
        let [resources, scopes, items] = B::SIGNAL.levels;
        let items = self.body[resources][0][scopes][0][items].as_array();
        items.expect("the signal this request is for")
    }
}

/// A collector that gives `answers` in turn and then takes everything.
async fn collector(answers: &'static [&'static str]) -> (String, mpsc::UnboundedReceiver<Received>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
    let url = format!("http://{}", listener.local_addr().expect("an address"));
    let (seen, received) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut answers = answers.iter();
        while let Ok((stream, _)) = listener.accept().await {
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.expect("a request line");
            let mut headers = HashMap::new();
            loop {
                let mut header = String::new();
                stream.read_line(&mut header).await.expect("a header");
                let Some((name, value)) = header.trim().split_once(": ") else {
                    break;
                };
                headers.insert(name.to_ascii_lowercase(), value.to_string());
            }
            let mut body = vec![0; headers["content-length"].parse().expect("a length")];
            stream.read_exact(&mut body).await.expect("a body");
            let answer = answers.next().copied().unwrap_or("200 OK");
            let answer = format!("HTTP/1.1 {answer}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            stream.write_all(answer.as_bytes()).await.expect("an answer");
            let body = serde_json::from_slice(&body).expect("JSON");
            if seen.send(Received { line, headers, body }).is_err() {
                return;
            }
        }
    });
    (url, received)
}

/// Telemetry that sends one signal, `TRACES`, `METRICS` or `LOGS`.
fn telemetry(signal: &str, variables: &[(&str, &str)]) -> Telemetry {
    Telemetry::start(|name| {
        let other = name.starts_with("OTEL_") && name.ends_with("_EXPORTER") && !name.contains(signal);
        if other {
            Some("none".to_string())
        } else {
            lookup(variables, name)
        }
    })
}

fn lookup(variables: &[(&str, &str)], name: &str) -> Option<String> {
    let found = variables.iter().find(|(key, _)| *key == name);
    found.map(|(_, value)| (*value).to_string())
}

fn target(variables: &[(&str, &str)]) -> Option<Target> {
    Target::from_env(&Spans::SIGNAL, |name| lookup(variables, name))
}

async fn flush(telemetry: &Telemetry) {
    telemetry.flush(Duration::from_secs(10)).await;
}

fn served() -> Served {
    Served {
        provider: "openai".to_string(),
        model: "gpt-test".to_string(),
        inclusive: Some(true),
    }
}

/// A span's attributes as `name: value`, whatever their type.
fn attributes(span: &Value) -> HashMap<&str, String> {
    let value = |attribute: &Value| match attribute["value"].as_object().and_then(|value| value.values().next()) {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    let attributes = span["attributes"].as_array().expect("attributes");
    attributes
        .iter()
        .map(|attribute| (attribute["key"].as_str().expect("a key"), value(attribute)))
        .collect()
}

fn named<'a>(spans: &'a [Value], name: &str) -> &'a Value {
    let found = spans.iter().find(|span| span["name"] == name);
    found.unwrap_or_else(|| panic!("no {name:?} in {spans:#?}"))
}

#[tokio::test]
async fn a_turn_is_one_trace_with_its_calls_under_it() {
    let (url, mut received) = collector(&[]).await;
    let telemetry = telemetry(
        "TRACES",
        &[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", &format!("{url}/")),
            ("OTEL_EXPORTER_OTLP_HEADERS", "x-team=red%20team, x-key=1"),
            ("OTEL_RESOURCE_ATTRIBUTES", "deployment.environment.name=test,broken"),
        ],
    );
    telemetry.turn_started("s1", None);
    let fields = [
        ("input_tokens", "120".to_string()),
        ("output_tokens", "8".to_string()),
        ("cache_read", "100".to_string()),
        ("cache_write", "0".to_string()),
        ("stop_reason", "tool_use".to_string()),
    ];
    let call = ModelCall::ended("stream_complete", &fields).expect("the call ended");
    telemetry.model_call("s1", &served(), &call, Duration::from_millis(250));
    telemetry.tool_finished("s1", "call_1", "bash", false, Duration::from_millis(40));
    // A child agent works for this turn, so it is part of its trace.
    telemetry.turn_started("child", Some("s1"));
    telemetry.turn_ended("child", true);
    telemetry.turn_ended("s1", true);
    flush(&telemetry).await;

    let request = received.recv().await.expect("a request");
    assert_eq!(request.line, "POST /v1/traces HTTP/1.1\r\n");
    assert_eq!(request.headers["content-type"], "application/json");
    assert_eq!(
        (request.headers["x-team"].as_str(), request.headers["x-key"].as_str()),
        ("red team", "1")
    );
    let resource = attributes(&request.body["resourceSpans"][0]["resource"]);
    assert_eq!(resource["service.name"], "horon-agent");
    assert_eq!(resource["deployment.environment.name"], "test");

    let spans = request.spans();
    assert_eq!(spans.len(), 4);
    let trace = spans[0]["traceId"].as_str().expect("a trace");
    assert_eq!(trace.len(), 32);
    assert!(spans.iter().all(|span| span["traceId"] == trace));

    let turn = spans.last().expect("the turn ends last");
    assert_eq!(turn["name"], "invoke_agent horon");
    assert!(turn.get("parentSpanId").is_none());
    let told = attributes(turn);
    assert_eq!(told["gen_ai.agent.invocation.root"], "true");
    assert_eq!(told["gen_ai.usage.input_tokens"], "120");
    assert_eq!(told["gen_ai.request.model"], "gpt-test");

    let model = named(spans, "chat gpt-test");
    assert_eq!((&model["kind"], &model["parentSpanId"]), (&json!(3), &turn["spanId"]));
    let told = attributes(model);
    assert_eq!(told["gen_ai.usage.cache_read.input_tokens"], "100");
    assert!(told["gen_ai.response.finish_reasons"].contains("tool_use"));
    assert!(!told.contains_key("gen_ai.usage.cache_write.input_tokens"));
    let nanos = |key: &str| {
        model[key]
            .as_str()
            .and_then(|time| time.parse::<u128>().ok())
            .expect("a time")
    };
    assert_eq!(nanos("endTimeUnixNano") - nanos("startTimeUnixNano"), 250_000_000);

    let tool = named(spans, "execute_tool bash");
    assert_eq!((&tool["kind"], &tool["status"]["code"]), (&json!(1), &json!(2)));
    assert_eq!(attributes(tool)["error.type"], "tool_error");

    let child = spans
        .iter()
        .find(|span| attributes(span)["gen_ai.conversation.id"] == "child");
    let child = child.expect("the child's turn");
    assert_eq!(child["parentSpanId"], turn["spanId"]);
    assert!(!attributes(child).contains_key("gen_ai.agent.invocation.root"));
}

#[tokio::test]
async fn a_turn_that_never_reported_its_end_is_closed_by_the_next_one() {
    let (url, mut received) = collector(&[]).await;
    let own = format!("{url}/own/path");
    let telemetry = telemetry("TRACES", &[("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", &own)]);
    telemetry.turn_started("s1", None);
    telemetry.turn_started("s1", None);
    telemetry.turn_ended("s1", false);
    // Outside a turn there is no trace to belong to.
    telemetry.tool_finished("s1", "call_1", "bash", true, Duration::ZERO);
    flush(&telemetry).await;

    let request = received.recv().await.expect("a request");
    assert_eq!(request.line, "POST /own/path HTTP/1.1\r\n");
    let errors: Vec<String> = request
        .spans()
        .iter()
        .map(|span| attributes(span)["error.type"].clone())
        .collect();
    assert_eq!(errors, ["cancelled", "turn_failed"]);
}

/// A batch is sent again when the collector is busy, and never when it says the
/// batch is wrong. Either way the next spans go out.
#[tokio::test]
async fn only_a_refusal_for_now_is_tried_again() {
    let (url, mut received) = collector(&["503 Busy\r\nRetry-After: 0", "200 OK", "400 Wrong"]).await;
    let endpoint = [("OTEL_EXPORTER_OTLP_ENDPOINT", url.as_str())];
    let telemetry = telemetry("TRACES", &endpoint);
    let turns = |count: usize| {
        for _ in 0..count {
            telemetry.turn_started("s1", None);
            telemetry.turn_ended("s1", true);
        }
    };
    // A full batch leaves by itself.
    turns(512);
    let mut sizes = Vec::new();
    for _ in 0..2 {
        sizes.push(received.recv().await.expect("the batch").spans().len());
    }
    turns(512);
    sizes.push(received.recv().await.expect("the refused batch").spans().len());
    turns(1);
    flush(&telemetry).await;
    sizes.push(received.recv().await.expect("the last span").spans().len());
    assert_eq!(sizes, [512, 512, 512, 1]);
}

/// Nobody listens: recording goes on, and the end of the process is not held up.
#[tokio::test]
async fn a_collector_that_is_gone_holds_nothing_up() {
    let port = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a port")
        .local_addr()
        .expect("an address")
        .port();
    let gone = format!("http://127.0.0.1:{port}");
    let telemetry = Telemetry::start(|name| lookup(&[("OTEL_EXPORTER_OTLP_ENDPOINT", &gone)], name));
    for _ in 0..10_000 {
        telemetry.turn_started("s1", None);
        telemetry.turn_ended("s1", true);
    }
    let started = std::time::Instant::now();
    telemetry.flush(Duration::from_millis(300)).await;
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
}

#[test]
fn only_the_end_of_a_call_is_a_call() {
    let ended = |phase: &str| ModelCall::ended(phase, &[("stop_reason", "none".to_string())]);
    assert_eq!(ended("stream_opened"), None);
    assert_eq!(ended("retry_after_compaction"), None);
    assert_eq!(ended("stream_complete"), Some(ModelCall::default()));
    let error = |phase: &str| ended(phase).and_then(|call| call.error);
    assert_eq!(error("stream_cancelled"), Some("cancelled"));
    assert_eq!(error("stream_event_error"), Some("provider_error"));
    assert_eq!(error("stream_error_retry_after_compaction"), Some("context_overflow"));
}

#[test]
fn the_standard_variables_name_the_collector() {
    let shown = |variables: &[(&str, &str)]| format!("{:?}", target(variables).expect("the signal is on"));
    assert!(shown(&[]).contains("url: \"http://localhost:4318/v1/traces\""));
    let own = shown(&[
        ("OTEL_EXPORTER_OTLP_ENDPOINT", "https://all.example"),
        ("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "https://traces.example/in"),
        ("OTEL_EXPORTER_OTLP_HEADERS", "authorization=Bearer%20secret"),
        ("OTEL_EXPORTER_OTLP_TIMEOUT", "2500"),
    ]);
    assert!(own.contains("url: \"https://traces.example/in\""), "{own}");
    assert!(own.contains("timeout: 2.5s"), "{own}");
    assert!(!own.contains("secret"), "a header value must not reach a log: {own}");
    for (chosen, on) in [
        ("otlp", true),
        ("console, otlp", true),
        ("none", false),
        ("console", false),
    ] {
        assert_eq!(target(&[("OTEL_TRACES_EXPORTER", chosen)]).is_some(), on, "{chosen}");
    }
}

#[test]
fn a_process_is_named_once_and_told_from_the_others() {
    let named = |variables: &[(&str, &str)]| {
        let resource = export::resource(&|name: &str| lookup(variables, name));
        let labels = attributes(&resource);
        let named = labels.into_iter().map(|(key, value)| (key.to_string(), value));
        named.collect::<HashMap<_, _>>()
    };
    let (one, other) = (named(&[]), named(&[]));
    assert_eq!(one["service.name"], "horon-agent");
    assert_ne!(one["service.instance.id"], other["service.instance.id"]);
    let own = named(&[
        ("OTEL_SERVICE_NAME", "mine"),
        (
            "OTEL_RESOURCE_ATTRIBUTES",
            "service.name=other,service.instance.id=pod-1",
        ),
    ]);
    assert_eq!(own["service.name"], "mine");
    assert_eq!(own["service.instance.id"], "pod-1");
}

/// One answered model call: 120 tokens in, 100 of them cached, and 8 out.
fn answered() -> ModelCall {
    ModelCall {
        input: 120,
        output: 8,
        cache_read: 100,
        ..ModelCall::default()
    }
}

/// The points of a metric, each with its attributes.
fn points<'a>(metrics: &'a [Value], name: &str) -> Vec<(HashMap<&'a str, String>, &'a Value)> {
    let metric = named(metrics, name);
    let data = metric.get("sum").or_else(|| metric.get("histogram")).expect("data");
    let points = data["dataPoints"].as_array().expect("points");
    points.iter().map(|point| (attributes(point), point)).collect()
}

#[tokio::test]
async fn metrics_add_the_calls_of_every_session_up() {
    let (url, mut received) = collector(&[]).await;
    let telemetry = telemetry("METRICS", &[("OTEL_EXPORTER_OTLP_ENDPOINT", url.as_str())]);
    for session in ["s1", "s2"] {
        telemetry.session_lifecycle(session, "session_start", "create");
        telemetry.turn_started(session, None);
        telemetry.model_call(session, &served(), &answered(), Duration::from_millis(250));
        telemetry.cost(&served(), Some(0.25));
        telemetry.tool_finished(session, "call", "bash", session == "s1", Duration::from_millis(40));
        telemetry.turn_ended(session, true);
    }
    telemetry.cost(&served(), None);
    flush(&telemetry).await;

    let request = received.recv().await.expect("a request");
    assert_eq!(request.line, "POST /v1/metrics HTTP/1.1\r\n");
    let metrics = request.items::<Metrics>();
    for (name, unit, expected) in [
        ("horon.session.count", "{session}", json!({"asInt": "2"})),
        (
            "gen_ai.client.inference.usage.input_tokens",
            "{token}",
            json!({"asInt": "240"}),
        ),
        (
            "gen_ai.client.inference.usage.cache_read.input_tokens",
            "{token}",
            json!({"asInt": "200"}),
        ),
        ("horon.cost.usage", "USD", json!({"asDouble": 0.5})),
    ] {
        let metric = named(metrics, name);
        assert_eq!(metric["unit"], unit);
        // Totals since the process started.
        assert_eq!(metric["sum"]["aggregationTemporality"], 2);
        assert_eq!(metric["sum"]["isMonotonic"], true);
        let points = points(metrics, name);
        assert_eq!(points.len(), 1, "{name}");
        let (key, value) = expected
            .as_object()
            .and_then(|value| value.iter().next())
            .expect("a value");
        assert_eq!(points[0].1[key], *value, "{name}");
        // A session of its own would be a series the backend keeps forever.
        assert!(!points[0].0.contains_key("gen_ai.conversation.id"));
    }
    let written = metrics
        .iter()
        .any(|metric| metric["name"].to_string().contains("cache_write"));
    assert!(!written, "nothing was written to a cache");

    let calls = points(metrics, "gen_ai.client.inference.duration");
    let (told, call) = &calls[0];
    assert_eq!(
        (
            told["gen_ai.provider.name"].as_str(),
            told["gen_ai.request.model"].as_str()
        ),
        ("openai", "gpt-test")
    );
    assert_eq!((&call["count"], &call["sum"]), (&json!("2"), &json!(0.5)));
    let bounds = call["explicitBounds"].as_array().expect("bounds");
    let buckets = call["bucketCounts"].as_array().expect("buckets");
    assert_eq!(buckets.len(), bounds.len() + 1);
    // 250 ms belongs to the bucket that ends at 0.25 s.
    let at = bounds
        .iter()
        .position(|bound| *bound == json!(0.25))
        .expect("the bound");
    assert_eq!(buckets[at], "2");

    let tools = points(metrics, "gen_ai.execute_tool.duration");
    let mut errors: Vec<_> = tools.iter().map(|(told, _)| told.get("error.type").cloned()).collect();
    errors.sort();
    assert_eq!(errors, [None, Some("tool_error".to_string())]);
}

#[tokio::test]
async fn a_metrics_request_says_the_totals_or_only_what_is_new() {
    for (preference, temporality, second) in [("cumulative", 2, "15"), ("delta", 1, "5")] {
        let (url, mut received) = collector(&[]).await;
        let telemetry = telemetry(
            "METRICS",
            &[
                ("OTEL_EXPORTER_OTLP_ENDPOINT", url.as_str()),
                ("OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE", preference),
            ],
        );
        let mut seen = Vec::new();
        for lines in [10, 5] {
            telemetry.count(&metrics::LINES, lines, vec![("type", json!("added"))]);
            flush(&telemetry).await;
            let request = received.recv().await.expect("a request");
            let metrics = request.items::<Metrics>();
            assert_eq!(metrics[0]["sum"]["aggregationTemporality"], temporality);
            seen.push(metrics[0]["sum"]["dataPoints"][0]["asInt"].clone());
        }
        assert_eq!(seen, [json!("10"), json!(second)], "{preference}");
        // Nothing happened since, so there is nothing to say.
        flush(&telemetry).await;
        assert!(received.try_recv().is_err());
    }
}

/// Names nobody foresaw share one series once there are too many.
#[test]
fn a_process_keeps_a_bounded_number_of_series() {
    let mut metrics = Metrics::from_env(&|_: &str| None);
    for tool in 0..2_500 {
        metrics.add(Measurement {
            instrument: &metrics::LINES,
            value: 1.0,
            attributes: vec![("type", json!(tool.to_string()))],
        });
    }
    let taken = metrics.take();
    let points = points(&taken, "horon.lines_of_code.count");
    assert_eq!(points.len(), 2_001);
    let (_, rest) = points
        .iter()
        .find(|(told, _)| told.contains_key("otel.metric.overflow"))
        .expect("the shared series");
    assert_eq!(rest["asInt"], "500");
}

#[tokio::test]
async fn an_event_names_the_turn_it_happened_in() {
    let (url, mut received) = collector(&[]).await;
    let telemetry = telemetry("LOGS", &[("OTEL_EXPORTER_OTLP_ENDPOINT", url.as_str())]);
    telemetry.session_lifecycle("s1", "session_start", "resume");
    telemetry.turn_started("s1", None);
    let about = vec![("horon.gate", json!("plan_mode"))];
    telemetry.event("s1", "horon.tool.blocked", true, about);
    flush(&telemetry).await;

    let request = received.recv().await.expect("a request");
    assert_eq!(request.line, "POST /v1/logs HTTP/1.1\r\n");
    let [started, blocked] = request.items::<Events>().as_slice() else {
        panic!("two events: {}", request.body)
    };
    assert_eq!(started["eventName"], "horon.session.start");
    assert_eq!(attributes(started)["horon.session.source"], "resume");
    assert!(started.get("traceId").is_none());
    assert_eq!(blocked["severityNumber"], 13);
    assert_eq!(attributes(blocked)["gen_ai.conversation.id"], "s1");
    assert_eq!(attributes(blocked)["horon.gate"], "plan_mode");
    assert_eq!(blocked["traceId"].as_str().map(str::len), Some(32));
    assert_eq!(blocked["spanId"].as_str().map(str::len), Some(16));
}
