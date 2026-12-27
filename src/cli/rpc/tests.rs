//! Tests for the stdio JSONL RPC adapter.
//!
//! The daemon end is scripted over an in-process socket pair, so these tests
//! exercise the real protocol path: stdin lines in, daemon requests out, daemon
//! events in, stdout frames out.

use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::cli::provider_init::ProviderChoice;
use crate::transport::{ReadHalf, Stream, WriteHalf};

use super::adapter::{self, Input};
use super::link;

const WAIT: Duration = Duration::from_secs(5);
const SESSION_ID: &str = "session_rpc_test";

async fn within<T>(what: &str, future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(WAIT, future)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

/// The host side of the connection: stdin writer, stdout lines, and the running
/// adapter.
struct Host {
    input: Option<DuplexStream>,
    output: Lines<BufReader<DuplexStream>>,
    serve: JoinHandle<anyhow::Result<()>>,
}

struct FakeDaemon {
    lines: Lines<BufReader<ReadHalf>>,
    writer: WriteHalf,
}

fn scripted_daemon() -> (link::Connector, mpsc::UnboundedReceiver<FakeDaemon>) {
    let (sender, daemons) = mpsc::unbounded_channel();
    let connector: link::Connector = std::sync::Arc::new(move || {
        let sender = sender.clone();
        Box::pin(async move {
            let (adapter_side, daemon_side) = Stream::pair()?;
            let (reader, writer) = adapter_side.into_split();
            let (daemon_reader, daemon_writer) = daemon_side.into_split();
            let _ = sender.send(FakeDaemon {
                lines: BufReader::new(daemon_reader).lines(),
                writer: daemon_writer,
            });
            Ok((reader, writer))
        })
    });
    (connector, daemons)
}

fn start_host(connector: link::Connector) -> Host {
    start_host_with_plan(connector, false)
}

fn start_host_with_plan(connector: link::Connector, plan_mode: bool) -> Host {
    let (output_writer, output_reader) = tokio::io::duplex(1 << 20);
    let (input_writer, input_reader) = tokio::io::duplex(1 << 20);
    let input: Input = Box::new(BufReader::new(input_reader));
    let serve = tokio::spawn(async move {
        adapter::run(adapter::Start {
            launch: link::Launch {
                provider: ProviderChoice::Auto,
                model: None,
                provider_profile: None,
                cwd: None,
                connector: Some(connector),
            },
            resume: None,
            plan_mode,
            out: Box::new(output_writer),
            input,
        })
        .await
    });
    Host {
        input: Some(input_writer),
        output: BufReader::new(output_reader).lines(),
        serve,
    }
}

impl FakeDaemon {
    async fn recv(&mut self) -> Value {
        let line = within("a daemon request", self.lines.next_line())
            .await
            .unwrap()
            .expect("the adapter closed the daemon socket");
        serde_json::from_str(&line).unwrap()
    }

    async fn recv_type(&mut self, kind: &str) -> Value {
        loop {
            let request = self.recv().await;
            if request["type"] == kind {
                return request;
            }
        }
    }

    async fn send(&mut self, frame: Value) {
        let mut line = frame.to_string();
        line.push('\n');
        self.writer.write_all(line.as_bytes()).await.unwrap();
        self.writer.flush().await.unwrap();
    }

    /// Answer the handshake every adapter start performs: subscribe, then
    /// history.
    async fn handshake(&mut self) {
        let subscribe = self.recv_type("subscribe").await;
        self.send(json!({"type": "ack", "id": subscribe["id"]})).await;
        let history = self.recv_type("get_history").await;
        self.send(history_frame(history["id"].as_u64().unwrap())).await;
    }
}

fn history_frame(id: u64) -> Value {
    json!({
        "type": "history",
        "id": id,
        "session_id": SESSION_ID,
        "messages": [],
        "provider_name": "test-provider",
        "provider_model": "test-model",
        "available_models": ["test-model", "other-model"],
    })
}

impl Host {
    async fn send(&mut self, value: Value) {
        self.send_raw(&format!("{value}\n")).await;
    }

    async fn send_raw(&mut self, text: &str) {
        let input = self.input.as_mut().expect("stdin open");
        input.write_all(text.as_bytes()).await.unwrap();
        input.flush().await.unwrap();
    }

    async fn recv(&mut self) -> Value {
        let line = within("a stdout frame", self.output.next_line())
            .await
            .unwrap()
            .expect("stdout closed");
        serde_json::from_str(&line).unwrap_or_else(|error| panic!("stdout line is not JSON ({error}): {line}"))
    }

    /// The three frames every start emits: `ready`, the widget acknowledgement,
    /// and the command list.
    async fn handshake(&mut self) {
        let ready = self.recv().await;
        assert_eq!(ready["type"], "ready", "{ready}");
        assert_eq!(ready["protocolVersion"], 1);
        assert_eq!(ready["supportedProtocolVersions"], json!([1]));
        assert_eq!(ready["maxFrameBytes"], 1024 * 1024);
        assert_eq!(ready["maxReassembledFrameBytes"], 64 * 1024 * 1024);
        assert_eq!(self.recv().await["type"], "extension_ui_request");
        assert_eq!(self.recv().await["type"], "available_commands_update");
    }

    /// Read until the response for `id`, returning everything before it.
    async fn response(&mut self, id: Value) -> (Vec<Value>, Value) {
        let mut before = Vec::new();
        loop {
            let frame = self.recv().await;
            if frame["type"] == "response" && frame["id"] == id {
                return (before, frame);
            }
            before.push(frame);
        }
    }

    async fn close(self) {
        let Host { input, output, serve } = self;
        drop(input);
        let _ = within("the adapter to stop on EOF", serve).await;
        // The adapter closes stdout when it returns.
        let _ = output;
    }
}

#[tokio::test]
async fn prompt_streams_one_turn_and_reports_once() {
    let (connector, mut daemons) = scripted_daemon();
    let mut host = start_host(connector);
    let mut daemon = daemons.recv().await.expect("a daemon connection");
    daemon.handshake().await;
    host.handshake().await;

    host.send(json!({"id": "p1", "type": "prompt", "message": "hello"}))
        .await;
    let message = daemon.recv_type("message").await;
    assert_eq!(message["content"], "hello");
    let message_id = message["id"].as_u64().unwrap();
    daemon.send(json!({"type": "ack", "id": message_id})).await;
    daemon.send(json!({"type": "text_delta", "text": "hi "})).await;
    daemon.send(json!({"type": "text_delta", "text": "there"})).await;
    daemon.send(json!({"type": "text_done"})).await;
    daemon.send(json!({"type": "message_end"})).await;
    daemon.send(json!({"type": "done", "id": message_id})).await;

    let (mut frames, response) = host.response(json!("p1")).await;
    assert_eq!(response["success"], true, "{response}");
    assert_eq!(response["command"], "prompt");
    assert!(response.get("data").is_none(), "prompt acks without data: {response}");

    // The response itself is already consumed, so append the trailing frames.
    while frames.last().map(|frame| frame["type"].as_str()) != Some(Some("session_settled")) {
        frames.push(host.recv().await);
    }
    let kinds: Vec<&str> = frames
        .iter()
        .map(|frame| frame["type"].as_str().unwrap_or_default())
        .collect();

    assert_eq!(kinds.first().copied(), Some("agent_start"), "{kinds:?}");
    assert_eq!(
        kinds.iter().filter(|kind| **kind == "prompt_result").count(),
        1,
        "{kinds:?}"
    );
    assert_eq!(
        kinds.iter().filter(|kind| **kind == "session_settled").count(),
        1,
        "{kinds:?}"
    );
    // A text delta is an `assistantMessageEvent` inside a `message_update`
    // frame, never a frame of its own, so the events are what gets checked.
    let events: Vec<&str> = frames
        .iter()
        .filter(|frame| frame["type"] == "message_update")
        .map(|frame| frame["assistantMessageEvent"]["type"].as_str().unwrap_or_default())
        .collect();
    assert!(events.contains(&"text_start"), "{events:?}");
    let deltas: Vec<&str> = frames
        .iter()
        .filter(|frame| frame["type"] == "message_update")
        .map(|frame| frame["assistantMessageEvent"]["delta"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(deltas.concat(), "hi there", "{deltas:?}");
    assert_eq!(kinds.last().copied(), Some("session_settled"));
    host.close().await;
}

/// The frames of one prompt, up to and including its `session_settled`.
async fn prompt_frames(host: &mut Host, id: &str) -> Vec<Value> {
    let (_, response) = host.response(json!(id)).await;
    assert_eq!(response["success"], true, "{response}");
    let mut frames = Vec::new();
    loop {
        let frame = host.recv().await;
        let settled = frame["type"] == "session_settled";
        frames.push(frame);
        if settled {
            return frames;
        }
    }
}

fn of_type<'a>(frames: &'a [Value], kind: &str) -> Vec<&'a Value> {
    frames.iter().filter(|frame| frame["type"] == kind).collect()
}

/// The daemon ends a response before it runs the response's tool calls, so
/// usage and tool output arrive after `message_end`.
#[tokio::test]
async fn tool_output_after_the_response_ends_belongs_to_its_step() {
    let (connector, mut daemons) = scripted_daemon();
    let mut host = start_host(connector);
    let mut daemon = daemons.recv().await.expect("a daemon connection");
    daemon.handshake().await;
    host.handshake().await;

    host.send(json!({"id": "p1", "type": "prompt", "message": "run it"}))
        .await;
    let message_id = daemon.recv_type("message").await["id"].clone();
    daemon.send(json!({"type": "ack", "id": message_id})).await;
    daemon
        .send(json!({"type": "tool_start", "id": "c1", "name": "bash"}))
        .await;
    daemon
        .send(json!({"type": "tool_input", "id": "c1", "delta": "{\"command\":\"ls\"}"}))
        .await;
    daemon
        .send(json!({"type": "tool_exec", "id": "c1", "name": "bash"}))
        .await;
    daemon.send(json!({"type": "message_end"})).await;
    daemon.send(json!({"type": "tokens", "input": 12, "output": 3})).await;
    daemon
        .send(json!({"type": "tool_done", "id": "c1", "name": "bash", "output": "tool-out"}))
        .await;
    daemon.send(json!({"type": "text_delta", "text": "done"})).await;
    daemon.send(json!({"type": "message_end"})).await;
    daemon.send(json!({"type": "done", "id": message_id})).await;

    let frames = prompt_frames(&mut host, "p1").await;
    let starts = of_type(&frames, "tool_execution_start");
    let ends = of_type(&frames, "tool_execution_end");
    assert_eq!((starts.len(), ends.len()), (1, 1), "{frames:?}");
    assert_eq!(starts[0]["args"], json!({"command": "ls"}));
    assert_eq!(ends[0]["result"]["content"][0]["text"], "tool-out");
    let turns = of_type(&frames, "turn_end");
    assert_eq!(turns.len(), 2, "{frames:?}");
    assert_eq!(turns[0]["toolResults"][0]["content"][0]["text"], "tool-out");
    assert_eq!(turns[0]["message"]["usage"]["input"], 12);
    host.close().await;
}

/// A cancelled turn's own `done` precedes the cancel's `interrupted`, which
/// then must not end the next prompt; a failed one says why.
#[tokio::test]
async fn cancelled_and_failed_prompts_say_so() {
    let (connector, mut daemons) = scripted_daemon();
    let mut host = start_host(connector);
    let mut daemon = daemons.recv().await.expect("a daemon connection");
    daemon.handshake().await;
    host.handshake().await;

    host.send(json!({"id": "p1", "type": "prompt", "message": "go"})).await;
    let message_id = daemon.recv_type("message").await["id"].clone();
    host.send(json!({"id": "a1", "type": "abort"})).await;
    daemon.recv_type("cancel").await;
    daemon.send(json!({"type": "text_delta", "text": "half"})).await;
    daemon
        .send(json!({"type": "turn_stopped", "reason": "interrupted", "message": "cancelled"}))
        .await;
    daemon.send(json!({"type": "done", "id": message_id})).await;
    daemon.send(json!({"type": "interrupted"})).await;
    daemon.send(json!({"type": "done", "id": message_id})).await;
    let frames = prompt_frames(&mut host, "p1").await;
    assert_eq!(of_type(&frames, "prompt_result")[0]["status"], "aborted");
    assert_eq!(of_type(&frames, "turn_end")[0]["message"]["stopReason"], "aborted");

    // Live daemons can terminate an aborted turn with `interrupted` directly
    // (before any `turn_stopped`); the assistant message must still close with
    // `stopReason: "aborted"`.
    host.send(json!({"id": "p1b", "type": "prompt", "message": "go directly"}))
        .await;
    let _message_id = daemon.recv_type("message").await["id"].clone();
    host.send(json!({"id": "a1b", "type": "abort"})).await;
    daemon.recv_type("cancel").await;
    daemon.send(json!({"type": "text_delta", "text": "부분"})).await;
    daemon.send(json!({"type": "interrupted"})).await;
    let direct_frames = prompt_frames(&mut host, "p1b").await;
    assert_eq!(of_type(&direct_frames, "prompt_result")[0]["status"], "aborted");
    assert_eq!(
        of_type(&direct_frames, "message_end")[1]["message"]["stopReason"],
        "aborted"
    );
    assert_eq!(
        of_type(&direct_frames, "turn_end")[0]["message"]["stopReason"],
        "aborted"
    );

    host.send(json!({"id": "p2", "type": "prompt", "message": "again"}))
        .await;
    let message_id = daemon.recv_type("message").await["id"].clone();
    daemon.send(json!({"type": "ack", "id": message_id})).await;
    daemon.send(json!({"type": "text_delta", "text": "half"})).await;
    daemon
        .send(json!({"type": "turn_stopped", "reason": "failure", "message": "HTTP 400"}))
        .await;
    daemon
        .send(json!({"type": "error", "id": message_id, "message": "HTTP 400"}))
        .await;
    let frames = prompt_frames(&mut host, "p2").await;
    let result = of_type(&frames, "prompt_result")[0];
    assert_eq!(
        (&result["status"], &result["error"]),
        (&json!("error"), &json!("HTTP 400"))
    );
    assert_eq!(of_type(&frames, "turn_end")[0]["message"]["stopReason"], "error");
    assert_eq!(of_type(&frames, "notice").len(), 1, "{frames:?}");
    host.close().await;
}

/// An acknowledged replacement is a prompt of its own, so one that is overtaken
/// before it runs still ends with a result.
#[tokio::test]
async fn a_replacement_prompt_that_never_runs_is_reported() {
    let (connector, mut daemons) = scripted_daemon();
    let mut host = start_host(connector);
    let mut daemon = daemons.recv().await.expect("a daemon connection");
    daemon.handshake().await;
    host.handshake().await;

    host.send(json!({"id": "p1", "type": "prompt", "message": "go"})).await;
    let message_id = daemon.recv_type("message").await["id"].clone();
    for command in [
        json!({"id": "p2", "type": "abort_and_prompt", "message": "second"}),
        json!({"id": "p3", "type": "abort_and_prompt", "message": "third"}),
        json!({"id": "a1", "type": "abort"}),
    ] {
        host.send(command).await;
        daemon.recv_type("cancel").await;
    }
    daemon
        .send(json!({"type": "turn_stopped", "reason": "interrupted", "message": "cancelled"}))
        .await;
    daemon.send(json!({"type": "done", "id": message_id})).await;

    let mut results = prompt_frames(&mut host, "p1").await;
    results.extend([
        host.recv().await,
        host.recv().await,
        host.recv().await,
        host.recv().await,
    ]);
    let ended: Vec<_> = of_type(&results, "prompt_result")
        .iter()
        .map(|frame| {
            (
                frame["id"].clone(),
                frame["status"].clone(),
                frame["agentInvoked"].clone(),
            )
        })
        .collect();
    let aborted = |id: &str, invoked: bool| (json!(id), json!("aborted"), json!(invoked));
    assert_eq!(ended, [aborted("p1", true), aborted("p2", false), aborted("p3", false)]);
    assert_eq!(of_type(&results, "session_settled").len(), 3, "{results:?}");
    host.close().await;
}

#[tokio::test]
async fn a_command_after_the_daemon_went_away_attaches_the_session_again() {
    let (connector, mut daemons) = scripted_daemon();
    let mut host = start_host(connector);
    let mut daemon = daemons.recv().await.expect("a daemon connection");
    daemon.handshake().await;
    host.handshake().await;

    host.send(json!({"id": "p1", "type": "prompt", "message": "go"})).await;
    daemon.recv_type("message").await;
    drop(daemon);
    let frames = prompt_frames(&mut host, "p1").await;
    assert_eq!(of_type(&frames, "prompt_result")[0]["status"], "error");

    host.send(json!({"id": "p2", "type": "prompt", "message": "again"}))
        .await;
    let mut daemon = daemons.recv().await.expect("a second daemon connection");
    let subscribe = daemon.recv_type("subscribe").await;
    assert_eq!(subscribe["target_session_id"], SESSION_ID);
    daemon.send(json!({"type": "ack", "id": subscribe["id"]})).await;
    let history = daemon.recv_type("get_history").await;
    daemon.send(history_frame(history["id"].as_u64().unwrap())).await;
    let message = daemon.recv_type("message").await;
    assert_eq!(message["content"], "again");
    daemon.send(json!({"type": "done", "id": message["id"]})).await;
    host.close().await;
}

struct EnvRestore(Vec<(&'static str, Option<std::ffi::OsString>)>);

impl EnvRestore {
    fn capture(keys: &[&'static str]) -> Self {
        Self(keys.iter().map(|k| (*k, std::env::var_os(k))).collect())
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        for (k, v) in &self.0 {
            match v {
                Some(val) => crate::env::set_var(k, val),
                None => crate::env::remove_var(k),
            }
        }
        crate::config::invalidate_config_cache();
    }
}

#[tokio::test]
async fn bash_command_enforces_policy_gates() {
    let _env_lock = crate::storage::lock_test_env();
    let _restore = EnvRestore::capture(&[
        "HORON_HOME",
        "HORON_AGENT_TOOL_PROFILE",
        "HORON_AGENT_DISABLED_TOOLS",
        "HORON_AGENT_DISABLE_BASE_TOOLS",
    ]);
    let home = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    crate::env::set_var("HORON_HOME", home.path());
    crate::env::remove_var("HORON_AGENT_TOOL_PROFILE");
    crate::env::remove_var("HORON_AGENT_DISABLED_TOOLS");
    crate::env::remove_var("HORON_AGENT_DISABLE_BASE_TOOLS");

    let run_rpc_bash = |plan: bool, cmd: String| async move {
        let (connector, mut daemons) = scripted_daemon();
        let mut host = start_host_with_plan(connector, plan);
        let mut daemon = daemons.recv().await.expect("a daemon connection");
        daemon.handshake().await;
        host.handshake().await;
        host.send(json!({"id": "b1", "type": "bash", "command": cmd})).await;
        let (_, resp) = host.response(json!("b1")).await;
        host.close().await;
        resp
    };

    // 1. tool_profile=none blocks bash without touching disk
    let blocked_file = scratch.path().join("blocked_profile.txt");
    crate::env::set_var("HORON_AGENT_TOOL_PROFILE", "none");
    crate::config::invalidate_config_cache();
    let resp = run_rpc_bash(false, format!("touch '{}'", blocked_file.display())).await;
    assert_eq!(resp["success"], false, "{resp}");
    assert_eq!(resp["code"], "bash_failed");
    assert!(!blocked_file.exists());
    crate::env::remove_var("HORON_AGENT_TOOL_PROFILE");

    // 2. disabled_tools=bash blocks bash
    crate::env::set_var("HORON_AGENT_DISABLED_TOOLS", "bash");
    crate::config::invalidate_config_cache();
    let resp = run_rpc_bash(false, format!("touch '{}'", blocked_file.display())).await;
    assert_eq!(resp["success"], false, "{resp}");
    assert!(!blocked_file.exists());
    crate::env::remove_var("HORON_AGENT_DISABLED_TOOLS");

    // 3. plan_mode blocks bash
    crate::config::invalidate_config_cache();
    let resp = run_rpc_bash(true, format!("touch '{}'", blocked_file.display())).await;
    assert_eq!(resp["success"], false, "{resp}");
    assert!(!blocked_file.exists());

    // 4. approval_mode=write blocks non-interactive RPC bash
    std::fs::write(home.path().join("config.toml"), "[tools]\napproval_mode = \"write\"\n").unwrap();
    crate::config::invalidate_config_cache();
    let resp = run_rpc_bash(false, "printf blocked".to_string()).await;
    assert_eq!(resp["success"], false, "{resp}");
    assert!(
        resp["error"].as_str().unwrap_or("").contains("needs approval"),
        "{resp}"
    );

    // 5. yolo allows safe bash, blocks destructive commands
    std::fs::write(home.path().join("config.toml"), "[tools]\napproval_mode = \"yolo\"\n").unwrap();
    crate::config::invalidate_config_cache();
    let resp = run_rpc_bash(false, "rm -rf /etc".to_string()).await;
    assert_eq!(resp["success"], false, "{resp}");

    let resp = run_rpc_bash(false, "printf rpc-ok".to_string()).await;
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(resp["data"]["output"], "rpc-ok");
}

#[tokio::test]
async fn tool_execution_end_sets_is_error_from_failure_verdict_when_error_field_is_absent() {
    let (connector, mut daemons) = scripted_daemon();
    let mut host = start_host(connector);
    let mut daemon = daemons.recv().await.expect("a daemon connection");
    daemon.handshake().await;
    host.handshake().await;

    host.send(json!({"id": "p1", "type": "prompt", "message": "run tools"}))
        .await;
    let msg = daemon.recv_type("message").await;
    let id = msg["id"].as_u64().unwrap();
    daemon.send(json!({"type": "ack", "id": id})).await;
    daemon
        .send(json!({"type": "tool_start", "id": "t-fail", "name": "eval"}))
        .await;
    daemon
        .send(json!({"type": "tool_exec", "id": "t-fail", "name": "eval"}))
        .await;
    daemon
        .send(json!({
            "type": "tool_done",
            "id": "t-fail",
            "name": "eval",
            "output": "ZeroDivisionError",
            "verdict": "failed"
        }))
        .await;
    daemon
        .send(json!({"type": "tool_start", "id": "t-partial", "name": "bash"}))
        .await;
    daemon
        .send(json!({"type": "tool_exec", "id": "t-partial", "name": "bash"}))
        .await;
    daemon
        .send(json!({
            "type": "tool_done",
            "id": "t-partial",
            "name": "bash",
            "output": "half done",
            "verdict": "partial"
        }))
        .await;
    daemon.send(json!({"type": "done", "id": id})).await;

    let mut ends = Vec::new();
    while ends.len() < 2 {
        let frame = host.recv().await;
        if frame["type"] == "tool_execution_end" {
            ends.push((
                frame["toolCallId"].as_str().unwrap_or("").to_string(),
                frame["isError"].as_bool(),
            ));
        }
    }
    assert_eq!(
        ends,
        vec![
            ("t-fail".to_string(), Some(true)),
            ("t-partial".to_string(), Some(false)),
        ]
    );
    host.close().await;
}
