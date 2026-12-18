#![cfg(unix)]
//! ACP v1 session lifecycle and authentication against a real daemon.
//!
//! Each test owns an isolated `horon-agent serve` started with `--model`, so the
//! daemon reports a model without a provider profile and no model turn runs.
//! Every line the adapter writes is parsed and schema-validated by the mock
//! client's frame parser.

#[path = "support/acp_client.rs"]
mod acp_client;
#[path = "support/acp_daemon.rs"]
mod acp_daemon;
#[path = "support/acp_schema.rs"]
mod acp_schema;
#[path = "support/lifecycle.rs"]
mod lifecycle;

mod acp {
    use super::acp_client::{Frame, FrameParser};
    use super::acp_daemon::AcpDaemon;
    use super::lifecycle::{BINARY, HOLD_TURN_PROMPT};
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader, Write};
    use std::path::Path;
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::mpsc::{Receiver, RecvTimeoutError};
    use std::time::{Duration, Instant};

    const RESPONSE: Duration = Duration::from_secs(60);

    fn isolate(command: &mut Command, root: &Path) {
        command.env_clear();
        if let Some(path) = std::env::var_os("PATH") {
            command.env("PATH", path);
        }
        command
            .env("HORON_HOME", root.join("home"))
            .env("HORON_AGENT_RUNTIME_DIR", root.join("rt"))
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root.join("config"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("HORON_AGENT_SOCKET", root.join("rt/horon-agent.sock"))
            .env("HORON_AGENT_NO_AUTO_UPDATE", "1")
            .env("HORON_AGENT_MEMORY_ENABLED", "0")
            .env("HORON_AGENT_MEMORY_SIDECAR_ENABLED", "0")
            .env("HORON_AGENT_NON_INTERACTIVE", "1")
            .env("HORON_AGENT_TOOL_PROFILE", "acp")
            .env_remove("HORON_AGENT_API_SOCKET");
    }

    struct Adapter {
        child: Child,
        stdin: Option<ChildStdin>,
        lines: Receiver<String>,
        parser: FrameParser,
        next_id: i64,
        early: Vec<(Value, Vec<Value>, Result<Value, Value>)>,
    }

    impl Adapter {
        /// An adapter for the daemon whose scratch root is `root` (home, rt and
        /// the socket under it), such as a scripted-provider [`AcpDaemon`].
        fn spawn_in(root: &Path) -> Self {
            let mut command = Command::new(BINARY);
            command.arg("acp");
            isolate(&mut command, root);
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(
                    std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(root.join("acp-stderr.log"))
                        .map(Stdio::from)
                        .unwrap_or_else(|_| Stdio::null()),
                )
                .spawn()
                .expect("spawn horon-agent acp");
            let stdin = child.stdin.take();
            let stdout = child.stdout.take().expect("adapter stdout");
            let (sender, lines) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if sender.send(line).is_err() {
                        break;
                    }
                }
            });
            let mut adapter = Self {
                child,
                stdin,
                lines,
                parser: FrameParser::new(),
                next_id: 0,
                early: Vec::new(),
            };
            let init = adapter.request("initialize", json!({"protocolVersion": 1}));
            assert_eq!(init["protocolVersion"], 1, "{init}");
            adapter
        }

        fn send(&mut self, method: &str, params: Value) -> Value {
            self.next_id += 1;
            let id = json!(self.next_id);
            self.parser.note_request(&id, method);
            let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
            let stdin = self.stdin.as_mut().expect("adapter stdin open");
            writeln!(stdin, "{line}").expect("write to the adapter");
            stdin.flush().expect("flush to the adapter");
            id
        }

        /// The response to request `id` (result or error), with every
        /// notification written before it.
        fn wait(&mut self, id: &Value) -> (Vec<Value>, Result<Value, Value>) {
            if let Some(position) = self.early.iter().position(|(early_id, _, _)| early_id == id) {
                let (_, before, result) = self.early.remove(position);
                return (before, result);
            }
            let end = Instant::now() + RESPONSE;
            let mut before = Vec::new();
            loop {
                let remaining = end.saturating_duration_since(Instant::now());
                let line = match self.lines.recv_timeout(remaining) {
                    Ok(line) => line,
                    Err(RecvTimeoutError::Timeout) => panic!("request {id} got no response within {RESPONSE:?}"),
                    Err(RecvTimeoutError::Disconnected) => panic!("the adapter closed stdout before answering {id}"),
                };
                match self.parser.parse(&line).unwrap_or_else(|error| panic!("{error}")) {
                    Frame::Response {
                        id: response_id,
                        result,
                    } if response_id == *id => return (before, result),
                    Frame::Response {
                        id: response_id,
                        result,
                    } => self.early.push((response_id, std::mem::take(&mut before), result)),
                    Frame::Notification { method, params } => before.push(json!({"method": method, "params": params})),
                    other => panic!("unexpected frame while waiting for {id}: {other:?}"),
                }
            }
        }

        fn call(&mut self, method: &str, params: Value) -> (Vec<Value>, Result<Value, Value>) {
            let id = self.send(method, params);
            self.wait(&id)
        }

        fn request(&mut self, method: &str, params: Value) -> Value {
            match self.call(method, params) {
                (_, Ok(result)) => result,
                (_, Err(error)) => panic!("{method} failed: {error}"),
            }
        }

        fn new_session(&mut self, cwd: &str) -> String {
            let result = self.request("session/new", json!({"cwd": cwd, "mcpServers": []}));
            result["sessionId"].as_str().expect("sessionId").to_string()
        }

        fn finish(mut self) {
            self.stdin.take();
            let end = Instant::now() + RESPONSE;
            loop {
                if let Some(status) = self.child.try_wait().expect("wait for the adapter") {
                    assert!(status.success(), "the adapter exits cleanly on stdin EOF: {status}");
                    return;
                }
                assert!(Instant::now() < end, "the adapter did not exit on stdin EOF");
                let remaining = end.saturating_duration_since(Instant::now());
                let _ = self.lines.recv_timeout(remaining.min(Duration::from_millis(50)));
            }
        }
    }

    impl Drop for Adapter {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn prompt(session_id: &str, text: &str) -> Value {
        json!({"sessionId": session_id, "prompt": [{"type": "text", "text": text}]})
    }

    /// Both tests below run a model turn, so the daemon serves it through the
    /// scripted provider profile.
    fn scripted_daemon() -> (AcpDaemon, String) {
        let daemon = AcpDaemon::start("acp");
        let work = daemon.root.join("work");
        std::fs::create_dir_all(&work).expect("work dir");
        (daemon, work.display().to_string())
    }

    #[test]
    fn is4_close_during_prompt_answers_cancelled() {
        let (daemon, work) = scripted_daemon();
        daemon.provider.hold_turn();
        let mut adapter = Adapter::spawn_in(&daemon.root);
        let session_id = adapter.new_session(&work);
        let prompt_id = adapter.send("session/prompt", prompt(&session_id, HOLD_TURN_PROMPT));
        daemon
            .provider
            .wait_for_request(HOLD_TURN_PROMPT, RESPONSE)
            .unwrap_or_else(|error| panic!("{error}\n{}", daemon.logs()));
        let close_id = adapter.send("session/close", json!({"sessionId": session_id}));
        let (_, prompt_result) = adapter.wait(&prompt_id);
        assert_eq!(prompt_result.expect("prompt result")["stopReason"], "cancelled");
        let (between, close_result) = adapter.wait(&close_id);
        assert_eq!(close_result.expect("close result"), json!({}));
        assert!(
            between
                .iter()
                .all(|note| note["params"]["update"]["sessionUpdate"] != "agent_message_chunk"),
            "no turn output after the cancelled response: {between:?}"
        );
        daemon.provider.release_turn();
        adapter.finish();
    }
}
