#![cfg(unix)]
//! ACP v2 stdio conformance suite and dual-stack validation (ACP v2 plan,
//! todo 12): one test per IS-1..IS-15 row plus the six dual-stack checks of
//! the migration guide and the v1-session-resumed-over-v2 check.
//!
//! Every test boots its own isolated `horon-agent serve` (the `acp` tool
//! profile and a provider profile pointed at the scripted upstream) and drives the
//! shipped `horon-agent acp` binary over stdio through the mock client in its
//! v2 mode. The client validates every frame it reads against the vendored
//! `schema-v2.0.0-alpha.16.json` as it arrives, and each test re-validates
//! every frame of the connection in both directions at the end and asserts
//! zero violations. Every wait is for an exact frame with a bounded timeout.
//!
//! One kind of frame is accounted for by name rather than validated: requests
//! this suite writes on purpose with params the schema refuses (the v1-only
//! methods on a v2 connection, a `null` id, an `sse` MCP server). The agent's
//! `id: null` error answer to the `null`-id probe is validated: the alpha.16
//! `Error` response branch allows `null` as that id ("only when the request's
//! id could not be determined, such as for a parse error or an invalid
//! request"), and the v2 `RequestId` `$def` binds a `result` response and a
//! request, not an error, so the validator accepts the answer. Its count is
//! still printed as `null_id_error_answers`.

#[path = "support/acp_client.rs"]
mod acp_client;
#[path = "support/acp_daemon.rs"]
mod acp_daemon;
#[path = "support/acp_schema.rs"]
mod acp_schema;
#[path = "support/lifecycle.rs"]
mod lifecycle;

use acp_client::{AcpClient, AcpClientError, AcpClientOptions};
use acp_daemon::AcpDaemon;
use acp_schema::{Direction, FrameValidator};
use lifecycle::Script;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Bound for one response or one awaited frame. Model turns run through the
/// scripted provider, so a turn is seconds; the bound only keeps a broken run from
/// hanging.
const WAIT: Duration = Duration::from_secs(120);

/// One mock-client connection plus the bookkeeping the end-of-test schema
/// tally needs.
struct Conn {
    client: AcpClient,
    label: String,
    version: u64,
    /// (id, method) of every request this client wrote.
    sent: Vec<(Value, String)>,
    /// Ids of requests written on purpose with params or a method the schema refuses.
    invalid_ids: Vec<Value>,
    /// Raw lines written on purpose that the schema refuses as a whole.
    invalid_lines: Vec<String>,
    /// Notifications already read while waiting for a specific one, oldest first.
    pulled: Vec<Value>,
}

impl Conn {
    fn v2(daemon: &AcpDaemon, label: &str) -> Self {
        Self::open(daemon.env_pairs(), AcpClientOptions::new(Vec::new()), 2, label)
    }

    /// A client whose reader validates against `version`'s schema. A v1 reader
    /// is what a v2 client sees from an agent that answered version 1.
    fn open(env: Vec<(String, String)>, options: AcpClientOptions, version: u64, label: &str) -> Self {
        let options = AcpClientOptions { env, ..options }
            .protocol_version(version)
            .deadline(WAIT);
        Self {
            client: AcpClient::spawn(options),
            label: label.to_string(),
            version,
            sent: Vec::new(),
            invalid_ids: Vec::new(),
            invalid_lines: Vec::new(),
            pulled: Vec::new(),
        }
    }

    fn v1(daemon: &AcpDaemon, label: &str) -> Self {
        Self::open(daemon.env_pairs(), AcpClientOptions::new(Vec::new()), 1, label)
    }

    /// The handshake this client's version writes; asserts the version answered.
    fn initialize(&mut self) -> Value {
        let params = self.client.initialize_params();
        let result = self.ok("initialize", params);
        assert_eq!(result["protocolVersion"], self.version, "{}: {result}", self.label);
        result
    }

    fn send(&mut self, method: &str, params: Value) -> Value {
        let id = json!(self.client.next_id());
        self.sent.push((id.clone(), method.to_string()));
        self.client
            .send_request(id.clone(), method, params)
            .unwrap_or_else(|error| panic!("{}: send {method}: {error}", self.label));
        id
    }

    fn wait(&mut self, method: &str, id: &Value) -> Result<Value, Value> {
        match self.client.await_response(method, id, WAIT) {
            Ok(result) => Ok(result),
            Err(AcpClientError::Rpc { error, .. }) => Err(error),
            Err(error) => panic!("{}: {method} (id {id}): {error}", self.label),
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        let id = self.send(method, params);
        self.wait(method, &id)
    }

    fn ok(&mut self, method: &str, params: Value) -> Value {
        self.call(method, params)
            .unwrap_or_else(|error| panic!("{}: {method} failed: {error}", self.label))
    }

    fn new_session(&mut self, cwd: &Path) -> String {
        self.new_session_with(json!({"cwd": cwd_str(cwd)}))
    }

    fn new_session_with(&mut self, params: Value) -> String {
        let created = self.ok("session/new", params);
        created["sessionId"].as_str().expect("a session id").to_string()
    }

    fn cursor(&self, session_id: &str) -> usize {
        self.client.state().cursor(session_id)
    }

    fn await_idle_after(&mut self, session_id: &str, cursor: usize) -> String {
        self.client
            .await_idle_after(session_id, cursor, WAIT)
            .unwrap_or_else(|| panic!("{}: no idle for {session_id} within {WAIT:?}", self.label))
    }

    /// One v2 prompt turn: the `messageId` the prompt was answered with, the
    /// session updates of `session_id` up to and including its idle state, and
    /// the idle stop reason.
    fn turn(&mut self, session_id: &str, text: &str) -> (String, Vec<Value>, String) {
        self.take_notes();
        let cursor = self.cursor(session_id);
        let message_id = self.prompt(session_id, text);
        let stop = self.await_idle_after(session_id, cursor);
        let updates = updates_of(&self.take_notes(), session_id);
        (message_id, updates, stop)
    }

    /// Every notification read so far and not yet taken, oldest first.
    fn take_notes(&mut self) -> Vec<Value> {
        let mut notes = std::mem::take(&mut self.pulled);
        notes.extend(self.client.drain_notifications());
        notes
    }

    fn prompt(&mut self, session_id: &str, text: &str) -> String {
        let result = self.ok(
            "session/prompt",
            json!({"sessionId": session_id, "prompt": [{"type": "text", "text": text}]}),
        );
        assert_eq!(
            result
                .as_object()
                .map(|object| object.keys().cloned().collect::<Vec<_>>()),
            Some(vec!["messageId".to_string()]),
            "a v2 prompt answers only its messageId: {result}"
        );
        result["messageId"].as_str().expect("a messageId").to_string()
    }

    /// Validates every frame of this connection in both directions, prints the
    /// tally and returns the number of violations.
    fn schema_violations(&self) -> usize {
        let mut agent = FrameValidator::for_version(self.version, Direction::AgentToClient);
        for (id, method) in &self.sent {
            agent.note_request(id, method);
        }
        let mut client = FrameValidator::for_version(self.version, Direction::ClientToAgent);
        let mut violations = 0;
        let mut null_id_errors = 0;
        let mut batch_lines = 0;
        let stdout = self.client.stdout_lines();
        for line in &stdout {
            let value: Value = serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("{}: stdout line is not JSON ({error}): {line}", self.label));
            let entries = match &value {
                Value::Array(entries) => {
                    batch_lines += 1;
                    entries.clone()
                }
                other => vec![other.clone()],
            };
            for entry in &entries {
                if let (Some(method), Some(id)) = (entry.get("method").and_then(Value::as_str), entry.get("id")) {
                    client.note_request(id, method);
                }
                if entry.get("id") == Some(&Value::Null) && entry.get("error").is_some() {
                    null_id_errors += 1;
                }
                for violation in agent.validate(entry) {
                    violations += 1;
                    eprintln!("{}-VIOLATION agent->client {violation} in {line}", self.label);
                }
            }
        }
        let stdin = self.client.stdin_lines();
        let mut deliberate = 0;
        for line in &stdin {
            if self.invalid_lines.contains(line) {
                deliberate += 1;
                continue;
            }
            let value: Value = serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("{}: stdin line is not JSON ({error}): {line}", self.label));
            let entries = match &value {
                Value::Array(entries) => entries.clone(),
                other => vec![other.clone()],
            };
            for entry in &entries {
                let probe =
                    entry.get("method").is_some() && entry.get("id").is_some_and(|id| self.invalid_ids.contains(id));
                if probe {
                    deliberate += 1;
                    continue;
                }
                for violation in client.validate(entry) {
                    violations += 1;
                    eprintln!("{}-VIOLATION client->agent {violation} in {line}", self.label);
                }
            }
        }
        eprintln!(
            "IS-SCHEMA-V{} {} agent_frames={} client_frames={} batch_lines={batch_lines} deliberate_error_probes={deliberate} null_id_error_answers={null_id_errors} violations={violations}",
            self.version,
            self.label,
            stdout.len(),
            stdin.len()
        );
        violations
    }

    fn assert_schema_clean(&self) {
        assert_eq!(self.schema_violations(), 0, "{}: schema violations", self.label);
    }
}

fn cwd_str(path: &Path) -> String {
    path.to_str().expect("a UTF-8 path").to_string()
}

fn work_dir(daemon: &AcpDaemon) -> PathBuf {
    let work = daemon.root.join("work");
    std::fs::create_dir_all(&work).expect("work dir");
    work
}

fn updates_of(notifications: &[Value], session_id: &str) -> Vec<Value> {
    notifications
        .iter()
        .filter(|note| note["method"] == "session/update" && note["params"]["sessionId"] == session_id)
        .map(|note| note["params"]["update"].clone())
        .collect()
}

fn of_kind<'a>(updates: &'a [Value], kind: &str) -> Vec<&'a Value> {
    updates
        .iter()
        .filter(|update| update["sessionUpdate"] == kind)
        .collect()
}

fn chunk_text(updates: &[Value], kind: &str) -> String {
    of_kind(updates, kind)
        .iter()
        .filter_map(|update| update["content"]["text"].as_str())
        .collect()
}

/// Dumps the daemon's logs when the test panics, before the daemon guard
/// removes its scratch root.
struct LogDump<'a>(&'a AcpDaemon);

impl Drop for LogDump<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            dump_logs(&self.0.root, &self.0.home);
        }
    }
}

fn dump_logs(root: &Path, home: &Path) {
    let mut logs: Vec<PathBuf> = std::fs::read_dir(home.join("logs"))
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    logs.sort();
    for log in logs {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        let lines: Vec<&str> = text.lines().filter(|line| !line.contains("TIMING")).collect();
        let start = lines.len().saturating_sub(80);
        eprintln!("--- {} ---\n{}", log.display(), lines[start..].join("\n"));
    }
    let daemon_log = std::fs::read_to_string(root.join("rt/daemon.log")).unwrap_or_default();
    let tail: Vec<&str> = daemon_log.lines().rev().take(40).collect();
    eprintln!("--- daemon.log (newest first) ---\n{}", tail.join("\n"));
}

/// Dual-stack 1: one daemon, a v1 and a v2 client; each gets its own
/// surface for initialize, session setup and a prompt.
#[test]
fn dual1_each_client_reaches_its_surface() {
    let daemon = AcpDaemon::start("acp");
    let _dump = LogDump(&daemon);
    let work = work_dir(&daemon);
    daemon
        .provider
        .script("DUAL1_V1", Script::Text("dual1 v1 reply".to_string()));
    daemon
        .provider
        .script("DUAL1_V2", Script::Text("dual1 v2 reply".to_string()));
    let mut v1 = Conn::v1(&daemon, "dual1-v1");
    let mut v2 = Conn::v2(&daemon, "dual1-v2");
    let first = v1.initialize();
    assert!(
        first["agentCapabilities"].is_object() && first.get("info").is_none(),
        "{first}"
    );
    let second = v2.initialize();
    assert!(
        second["capabilities"].is_object() && second.get("agentCapabilities").is_none(),
        "{second}"
    );

    let created = v1.ok("session/new", json!({"cwd": cwd_str(&work), "mcpServers": []}));
    assert!(created["modes"].is_object(), "the v1 setup answer: {created}");
    let v1_session = created["sessionId"].as_str().expect("a session id").to_string();
    let answer = v1.ok(
        "session/prompt",
        json!({"sessionId": v1_session, "prompt": [{"type": "text", "text": "DUAL1_V1 hi"}]}),
    );
    assert_eq!(answer["stopReason"], "end_turn", "{answer}");

    let v2_session = v2.new_session(&work);
    let (_, updates, stop) = v2.turn(&v2_session, "DUAL1_V2 hi");
    assert_eq!(stop, "end_turn");
    assert!(
        chunk_text(&updates, "agent_message_chunk").contains("dual1 v2 reply"),
        "{updates:?}"
    );
    v1.assert_schema_clean();
    v2.assert_schema_clean();
}
