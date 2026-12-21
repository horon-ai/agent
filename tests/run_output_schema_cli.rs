//! `horon-agent run --output-schema` through the real binary, against a loopback
//! OpenAI-compatible mock that answers each request with the next scripted reply.
use serde_json::{Value, json};
use std::process::{Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const RUN_DEADLINE: Duration = Duration::from_secs(90);
const SCHEMA: &str =
    r#"{"type":"object","properties":{"files":{"type":"array","items":{"type":"string"}}},"required":["files"]}"#;

/// One model response.
#[derive(Clone)]
enum Reply {
    Text(&'static str),
    /// A `yield` call with these arguments.
    Yield(Value),
}
use Reply::{Text, Yield};

/// Serve `script` and record every request body.
async fn start_mock(script: Vec<Reply>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind the mock");
    let base_url = format!("http://{}/v1", listener.local_addr().expect("the mock's address"));
    let bodies = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&bodies);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let Ok(body) = read_body(&mut socket).await else {
                continue;
            };
            let index = {
                let mut seen = seen.lock().expect("the request log");
                seen.push(body);
                seen.len() - 1
            };
            // A request past the script gets the last reply, and the test's
            // request count reports it.
            let reply = script.get(index).or(script.last()).cloned().expect("a scripted reply");
            socket
                .write_all(response(index, &reply).as_bytes())
                .await
                .expect("answer");
            socket.shutdown().await.expect("close");
        }
    });
    (base_url, bodies)
}

async fn read_body(socket: &mut TcpStream) -> std::io::Result<String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let read = socket.read(&mut chunk).await?;
        if read == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buffer.extend_from_slice(&chunk[..read]);
        let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&buffer[..end]).to_ascii_lowercase();
        let length: usize = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0);
        if buffer.len() >= end + 4 + length {
            return Ok(String::from_utf8_lossy(&buffer[end + 4..]).into_owned());
        }
    }
}

fn response(index: usize, reply: &Reply) -> String {
    let (delta, finish) = match reply {
        Text(text) => (json!({"role": "assistant", "content": text}), "stop"),
        Yield(arguments) => (
            json!({"role": "assistant", "tool_calls": [{"index": 0, "id": format!("call_{index}"), "type": "function",
                   "function": {"name": "yield", "arguments": arguments.to_string()}}]}),
            "tool_calls",
        ),
    };
    let frame = |delta: Value, finish: Value| {
        json!({"id": "c", "object": "chat.completion.chunk", "model": "qa-model",
               "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
    };
    let sse = format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        frame(delta, Value::Null),
        frame(json!({}), json!(finish))
    );
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
        sse.len()
    )
}

/// Run one scripted conversation; returns the output and the request bodies.
async fn run(script: Vec<Reply>, args: &[&str]) -> (Output, Vec<String>) {
    let (base_url, bodies) = start_mock(script).await;
    let dir = tempfile::tempdir().expect("a temporary home");
    let home = dir.path();
    let config = format!(
        "[compaction]\nbackground = false\n\n[provider]\ndefault_provider = \"mock\"\ndefault_model = \"qa-model\"\n\n\
[providers.mock]\ntype = \"openai-compatible\"\nbase_url = \"{base_url}\"\nauth = \"none\"\n\
default_model = \"qa-model\"\nmodels = [{{ id = \"qa-model\" }}]\n"
    );
    std::fs::write(home.join("config.toml"), config).expect("the config");
    std::fs::write(home.join("schema.json"), SCHEMA).expect("the schema");
    let child = tokio::process::Command::new(env!("CARGO_BIN_EXE_horon-agent"))
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("HORON_HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("HORON_AGENT_NON_INTERACTIVE", "1")
        .env("HORON_AGENT_NO_AUTO_UPDATE", "1")
        .env("HORON_AGENT_MEMORY_ENABLED", "0")
        .env("HORON_AGENT_MEMORY_SIDECAR_ENABLED", "0")
        .env("HORON_AGENT_RUN_MCP", "0")
        .env("NO_COLOR", "1")
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .args(["run", "hi", "--no-update"])
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("the CLI spawns");
    let output = tokio::time::timeout(RUN_DEADLINE, child.wait_with_output())
        .await
        .expect("the CLI finishes in time")
        .expect("the CLI output");
    let bodies = bodies.lock().expect("the request log").clone();
    (output, bodies)
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_corrected_answer_is_all_that_reaches_standard_output() {
    let script = vec![
        Yield(json!({"data": {"files": "a"}})),
        Yield(json!({"data": {"files": ["a"]}})),
    ];
    let (output, requests) = run(script, &["--output-schema", "@schema.json"]).await;
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "{\"files\":[\"a\"]}\n");
    assert_eq!(requests.len(), 2, "handing the answer in ends the run");
    assert!(requests[1].contains("does not match the output schema"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_ends_in_prose_is_asked_for_the_answer() {
    let script = vec![Text("All done."), Text("```json\n{\"files\": []}\n```")];
    let (output, requests) = run(script, &["--output-schema", SCHEMA]).await;
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(text(&output.stdout), "{\"files\":[]}\n");
    assert_eq!(requests.len(), 2);
    assert!(requests[1].contains("The turn ended without a result"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_without_a_matching_answer_fails() {
    let (output, requests) = run(vec![Text("All done.")], &["--output-schema", SCHEMA]).await;
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(text(&output.stdout), "");
    assert!(text(&output.stderr).contains("without a result that matches the output schema"));
    assert_eq!(requests.len(), 3, "one turn end and two reminders");

    let script = vec![Yield(json!({"error": "the disk is not mounted"}))];
    let (output, requests) = run(script, &["--output-schema", SCHEMA]).await;
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("the disk is not mounted"));
    assert_eq!(requests.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn both_reports_carry_the_answer_beside_the_text() {
    let script = || vec![Yield(json!({"data": {"files": ["a"]}}))];
    let (output, _) = run(script(), &["--json", "--output-schema", SCHEMA]).await;
    let report: Value = serde_json::from_slice(&output.stdout).expect("one JSON report");
    assert_eq!(report["structured_output"], json!({"files": ["a"]}));

    let (output, _) = run(script(), &["--ndjson", "--output-schema", SCHEMA]).await;
    let stdout = text(&output.stdout);
    let done: Value = serde_json::from_str(stdout.lines().last().expect("events")).expect("a JSON line");
    assert_eq!(done["type"], "done", "{stdout}");
    assert_eq!(done["structured_output"], json!({"files": ["a"]}));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_schema_nothing_can_check_stops_the_run_before_any_request() {
    for (schema, reason) in [
        ("{\"type\": 5}", "output_schema must be a JSON Schema object"),
        ("{", "the output schema is not JSON"),
        ("@missing.json", "cannot read missing.json"),
    ] {
        let (output, requests) = run(vec![Text("unreachable")], &["--output-schema", schema]).await;
        assert_eq!(output.status.code(), Some(1), "{schema}");
        let stderr = text(&output.stderr);
        assert!(
            stderr.contains("--output-schema") && stderr.contains(reason),
            "{stderr}"
        );
        assert_eq!(requests.len(), 0, "{schema}");
    }
}
