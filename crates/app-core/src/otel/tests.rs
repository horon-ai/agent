//! What a collector on this machine receives.

use super::*;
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
        self.body["resourceSpans"][0]["scopeSpans"][0]["spans"]
            .as_array()
            .expect("spans")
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

fn telemetry(variables: &[(&str, &str)]) -> Telemetry {
    Telemetry::start(target(variables))
}

fn target(variables: &[(&str, &str)]) -> Target {
    Target::from_env(|name| {
        let found = variables.iter().find(|(key, _)| *key == name);
        found.map(|(_, value)| (*value).to_string())
    })
}

async fn flush(telemetry: &Telemetry) {
    telemetry.exporter.flush(Duration::from_secs(10)).await;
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
    let telemetry = telemetry(&[
        ("OTEL_EXPORTER_OTLP_ENDPOINT", &format!("{url}/")),
        ("OTEL_EXPORTER_OTLP_HEADERS", "x-team=red%20team, x-key=1"),
        ("OTEL_RESOURCE_ATTRIBUTES", "deployment.environment.name=test,broken"),
    ]);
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
    let telemetry = telemetry(&[("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", &format!("{url}/own/path"))]);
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
    let telemetry = telemetry(&endpoint);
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
    let telemetry = telemetry(&[("OTEL_EXPORTER_OTLP_ENDPOINT", &format!("http://127.0.0.1:{port}"))]);
    for _ in 0..10_000 {
        telemetry.turn_started("s1", None);
        telemetry.turn_ended("s1", true);
    }
    let started = std::time::Instant::now();
    telemetry.exporter.flush(Duration::from_millis(300)).await;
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
    let shown = |variables: &[(&str, &str)]| format!("{:?}", target(variables));
    assert!(shown(&[]).contains("url: \"http://localhost:4318/v1/traces\""));
    let own = shown(&[
        ("OTEL_EXPORTER_OTLP_ENDPOINT", "https://all.example"),
        ("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT", "https://traces.example/in"),
        ("OTEL_EXPORTER_OTLP_HEADERS", "authorization=Bearer%20secret"),
        ("OTEL_EXPORTER_OTLP_TIMEOUT", "2500"),
        ("OTEL_SERVICE_NAME", "mine"),
        ("OTEL_RESOURCE_ATTRIBUTES", "service.name=other"),
    ]);
    assert!(own.contains("url: \"https://traces.example/in\""), "{own}");
    assert!(own.contains("timeout: 2.5s"), "{own}");
    assert!(
        own.contains("(\"service.name\", \"mine\")") && !own.contains("other"),
        "{own}"
    );
    assert!(!own.contains("secret"), "a header value must not reach a log: {own}");
}
