#![cfg(unix)]
//! ACP v1 stdio conformance suite: one test per IS row of the ACP v1 plan.
//!
//! Every test boots its own isolated `horon-agent serve` (the `acp` tool
//! profile and a provider profile pointed at the scripted upstream) and drives the
//! shipped `horon-agent acp` binary over stdio through the mock client. Each
//! test then validates every frame in both directions against the vendored
//! `schema-v1.32.0.json` and asserts zero violations. Frames a test writes on
//! purpose to probe an error path are named as such and left out of the
//! client-direction count; the agent's answers to them are still validated.

#[path = "support/acp_client.rs"]
mod acp_client;
#[path = "support/acp_daemon.rs"]
mod acp_daemon;
#[path = "support/acp_schema.rs"]
mod acp_schema;
#[path = "support/lifecycle.rs"]
mod lifecycle;

use acp_client::{AcpClient, AcpClientError, AcpClientOptions, ClientCapabilities, PermissionOutcome};
use acp_daemon::AcpDaemon;
use acp_schema::{Direction, FrameValidator};
use lifecycle::{Script, TOOL_PROMPT};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Bound for one response or one awaited event. Model turns run through the
/// scripted provider, so a turn is seconds, not minutes; the bound only keeps a
/// broken run from hanging.
const WAIT: Duration = Duration::from_secs(120);

struct Conn {
    client: AcpClient,
    label: String,
    /// (id, method) of every request this client wrote.
    sent: Vec<(Value, String)>,
    /// Ids of requests written on purpose with params the schema refuses.
    invalid_ids: Vec<Value>,
    /// Methods of notifications written on purpose that the schema does not know.
    invalid_methods: Vec<String>,
    /// Raw lines written on purpose that are not JSON-RPC at all.
    invalid_lines: Vec<String>,
    capabilities: ClientCapabilities,
}

impl Conn {
    fn open(daemon: &AcpDaemon, capabilities: ClientCapabilities, label: &str) -> Self {
        Self::open_env(daemon.env_pairs(), capabilities, label)
    }

    fn open_env(env: Vec<(String, String)>, capabilities: ClientCapabilities, label: &str) -> Self {
        let client = AcpClient::spawn(AcpClientOptions::new(env).capabilities(capabilities).deadline(WAIT));
        Self {
            client,
            label: label.to_string(),
            sent: Vec::new(),
            invalid_ids: Vec::new(),
            invalid_methods: Vec::new(),
            invalid_lines: Vec::new(),
            capabilities,
        }
    }

    /// `initialize` with this client's capabilities, with `extra` merged into
    /// `clientCapabilities` (for example `auth.terminal`, `session.notices`).
    fn initialize(&mut self, extra: Value) -> Value {
        let mut capabilities = self.capabilities.to_json();
        if let (Some(target), Some(extra)) = (capabilities.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                target.insert(key.clone(), value.clone());
            }
        }
        let result = self.ok(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": capabilities,
                "clientInfo": {"name": "acp-stdio-suite", "version": "1.0.0"},
            }),
        );
        assert_eq!(result["protocolVersion"], 1, "{result}");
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

    /// A request whose params break the schema on purpose.
    fn send_invalid(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params);
        self.invalid_ids.push(id.clone());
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

    fn err(&mut self, method: &str, params: Value) -> Value {
        match self.call(method, params) {
            Err(error) => error,
            Ok(result) => panic!("{}: {method} succeeded unexpectedly: {result}", self.label),
        }
    }

    fn err_invalid(&mut self, method: &str, params: Value) -> Value {
        let id = self.send_invalid(method, params);
        match self.wait(method, &id) {
            Err(error) => error,
            Ok(result) => panic!("{}: {method} succeeded unexpectedly: {result}", self.label),
        }
    }

    fn new_session(&mut self, cwd: &Path) -> String {
        self.new_session_with(json!({"cwd": cwd_str(cwd), "mcpServers": []}))
    }

    fn new_session_with(&mut self, params: Value) -> String {
        let created = self.ok("session/new", params);
        created["sessionId"].as_str().expect("a session id").to_string()
    }

    /// The prompt result and the session/update payloads written before it.
    fn prompt(&mut self, session_id: &str, text: &str) -> (Result<Value, Value>, Vec<Value>) {
        self.client.drain_notifications();
        let result = self.call(
            "session/prompt",
            json!({"sessionId": session_id, "prompt": [{"type": "text", "text": text}]}),
        );
        (result, session_updates(&self.client.drain_notifications()))
    }

    fn prompt_ok(&mut self, session_id: &str, text: &str) -> (String, Vec<Value>) {
        let (result, updates) = self.prompt(session_id, text);
        let result = result.unwrap_or_else(|error| panic!("{}: prompt {text:?}: {error}", self.label));
        (
            result["stopReason"].as_str().expect("a stopReason").to_string(),
            updates,
        )
    }

    fn set_mode(&mut self, session_id: &str, mode_id: &str) {
        assert_eq!(
            self.ok("session/set_mode", json!({"sessionId": session_id, "modeId": mode_id})),
            json!({})
        );
    }

    /// The next session/update of `kind` (earlier ones of other kinds are
    /// skipped), whether it was already buffered or is still to arrive.
    fn await_update(&mut self, kind: &str) -> Value {
        loop {
            let note = self
                .client
                .next_notification(WAIT)
                .unwrap_or_else(|error| panic!("{}: waiting for {kind}: {error}", self.label));
            if note["method"] == "session/update" && note["params"]["update"]["sessionUpdate"] == kind {
                return note["params"]["update"].clone();
            }
        }
    }

    /// Validates every frame of this connection in both directions and prints
    /// the tally; returns the number of violations.
    fn schema_violations(&self) -> usize {
        let mut agent = FrameValidator::new(Direction::AgentToClient);
        for (id, method) in &self.sent {
            agent.note_request(id, method);
        }
        let mut client = FrameValidator::new(Direction::ClientToAgent);
        let mut violations = 0;
        let stdout = self.client.stdout_lines();
        for line in &stdout {
            let value: Value = serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("{}: stdout line is not JSON ({error}): {line}", self.label));
            if let (Some(method), Some(id)) = (value.get("method").and_then(Value::as_str), value.get("id")) {
                client.note_request(id, method);
            }
            for violation in agent.validate(&value) {
                violations += 1;
                eprintln!("{}-VIOLATION agent->client {violation} in {line}", self.label);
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
            let method = value.get("method").and_then(Value::as_str);
            let probe = match (method, value.get("id")) {
                (Some(_), Some(id)) => self.invalid_ids.contains(id),
                (Some(method), None) => self.invalid_methods.iter().any(|name| name == method),
                (None, _) => false,
            };
            if probe {
                deliberate += 1;
                continue;
            }
            for violation in client.validate(&value) {
                violations += 1;
                eprintln!("{}-VIOLATION client->agent {violation} in {line}", self.label);
            }
        }
        eprintln!(
            "IS-SCHEMA {} agent_frames={} client_frames={} deliberate_error_probes={deliberate} violations={violations}",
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

fn session_updates(notifications: &[Value]) -> Vec<Value> {
    notifications
        .iter()
        .filter(|note| note["method"] == "session/update")
        .map(|note| note["params"]["update"].clone())
        .collect()
}

fn kinds(updates: &[Value]) -> Vec<String> {
    updates
        .iter()
        .filter_map(|update| update["sessionUpdate"].as_str().map(str::to_string))
        .collect()
}

fn text_of(updates: &[Value], kind: &str) -> String {
    updates
        .iter()
        .filter(|update| update["sessionUpdate"] == kind)
        .filter_map(|update| update["content"]["text"].as_str())
        .collect()
}

fn mentions(values: &[Value], needle: &str) -> bool {
    values.iter().any(|value| value.to_string().contains(needle))
}

fn assert_not_found(error: &Value, session_id: &str) {
    assert_eq!(error["code"], -32002, "{error}");
    assert_eq!(error["data"]["sessionId"], session_id, "{error}");
}

fn tool_turn(name: &str, arguments: Value, follow_up: &str) -> Script {
    Script::ToolCall {
        name: name.to_string(),
        arguments_json: arguments.to_string(),
        follow_up: follow_up.to_string(),
    }
}

static TOOL_CALL_INDEX: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// One function call as the Chat Completions stream announces it.
fn function_call_frames(call_id: &str, name: &str, arguments: &Value) -> Vec<Value> {
    let index = TOOL_CALL_INDEX.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let arguments = arguments.to_string();
    vec![
        lifecycle::chat_chunk(
            json!({"role": "assistant", "tool_calls": [{
                "index": index, "id": call_id, "type": "function",
                "function": {"name": name, "arguments": ""}}]}),
            None,
        ),
        lifecycle::chat_chunk(
            json!({"tool_calls": [{"index": index, "function": {"arguments": arguments}}]}),
            None,
        ),
    ]
}

/// A response the provider cut at its output limit. The daemon asks for a
/// continuation (a user reminder naming the stop reason) up to three times
/// before it stops the turn, so the same script also answers that reminder.
fn register_output_limit(daemon: &AcpDaemon, needle: &str, text: &str) {
    let script = Script::Frames {
        frames: vec![
            lifecycle::chat_chunk(json!({"role": "assistant", "content": text}), None),
            lifecycle::chat_chunk(json!({}), Some("length")),
        ],
        follow_up: ("call_unused_output_limit".to_string(), String::new()),
    };
    daemon.provider.script(needle, script.clone());
    daemon.provider.script("stop_reason: length", script);
}

fn completed() -> Value {
    lifecycle::chat_chunk(json!({}), Some("tool_calls"))
}

/// The provider request body that contains every needle; the turn that sent
/// it has already been answered, so the body is present.
fn provider_body(daemon: &AcpDaemon, needles: &[&str]) -> String {
    daemon
        .provider
        .requests()
        .into_iter()
        .find(|body| needles.iter().all(|needle| body.contains(needle)))
        .unwrap_or_else(|| panic!("no provider request contains all of {needles:?}\n{}", daemon.logs()))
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

/// IS-4: session/new (cwd required and absolute, additionalDirectories reach
/// the model), session/list (cwd filter, bad cursor, empty), session/close
/// (in-flight prompt ends cancelled, then -32002), unknown sessions -32002 with
/// data.sessionId, session/resume without replay, session/delete idempotent,
/// and session/load replaying the history faithfully before its response.
#[test]
fn is4_lifecycle() {
    let daemon = AcpDaemon::start("acp");
    let _dump = LogDump(&daemon);
    let work = work_dir(&daemon);
    let extra = daemon.root.join("extra-dir");
    std::fs::create_dir_all(&extra).expect("extra dir");
    let fixture = work.join("is4-fixture.txt");
    std::fs::write(&fixture, "is4 tool fixture\n").expect("fixture");
    daemon
        .provider
        .script("IS4_FIRST", Script::Text("is4 first reply".to_string()));
    daemon
        .provider
        .script("IS4_HOLD", Script::HoldOpen("is4 partial ".to_string()));
    daemon.provider.script(
        "IS4_TOOL",
        tool_turn("read", json!({"file_path": cwd_str(&fixture)}), "is4 tool done"),
    );
    let mut conn = Conn::open(&daemon, ClientCapabilities::default(), "is4a");
    conn.initialize(json!({}));

    let missing = conn.err_invalid("session/new", json!({"mcpServers": []}));
    assert_eq!(missing["code"], -32602, "{missing}");
    let relative = conn.err("session/new", json!({"cwd": "work", "mcpServers": []}));
    assert_eq!(relative["code"], -32602, "{relative}");
    let absent = conn.err(
        "session/new",
        json!({"cwd": cwd_str(&work.join("absent")), "mcpServers": []}),
    );
    assert_eq!(absent["code"], -32602, "{absent}");
    let relative_dir = conn.err(
        "session/new",
        json!({"cwd": cwd_str(&work), "mcpServers": [], "additionalDirectories": ["extra-dir"]}),
    );
    assert_eq!(relative_dir["code"], -32602, "{relative_dir}");

    let first = conn.new_session_with(json!({
        "cwd": cwd_str(&work),
        "mcpServers": [],
        "additionalDirectories": [cwd_str(&extra)],
    }));
    let (stop, updates) = conn.prompt_ok(&first, "IS4_FIRST hello");
    assert_eq!(stop, "end_turn");
    assert!(text_of(&updates, "agent_message_chunk").contains("is4 first reply"));
    let body = provider_body(&daemon, &["IS4_FIRST"]);
    assert!(
        body.contains("Additional directories:") && body.contains(&cwd_str(&extra)),
        "additionalDirectories reach the model's request"
    );

    let tool_session = conn.new_session(&work);
    let (stop, _) = conn.prompt_ok(&tool_session, "IS4_TOOL read the fixture");
    assert_eq!(stop, "end_turn");

    let listed = conn.ok("session/list", json!({}));
    let sessions = listed["sessions"].as_array().expect("sessions");
    let row = sessions
        .iter()
        .find(|info| info["sessionId"] == first.as_str())
        .unwrap_or_else(|| panic!("the prompted session is listed: {listed}"));
    assert_eq!(row["cwd"], cwd_str(&work), "{row}");
    for info in sessions {
        assert!(Path::new(info["cwd"].as_str().expect("cwd")).is_absolute(), "{info}");
    }
    let filtered = conn.ok("session/list", json!({"cwd": cwd_str(&work)}));
    assert!(
        filtered["sessions"]
            .as_array()
            .expect("sessions")
            .iter()
            .any(|info| info["sessionId"] == first.as_str()),
        "{filtered}"
    );
    let empty = conn.ok("session/list", json!({"cwd": "/nowhere/is4"}));
    assert_eq!(empty, json!({"sessions": []}));
    let bad_cursor = conn.err("session/list", json!({"cursor": "!!!!"}));
    assert_eq!(bad_cursor["code"], -32602, "{bad_cursor}");

    let held = conn.new_session(&work);
    let prompt_id = conn.send(
        "session/prompt",
        json!({"sessionId": held, "prompt": [{"type": "text", "text": "IS4_HOLD stream"}]}),
    );
    daemon
        .provider
        .wait_for_hold_open_opened(WAIT)
        .unwrap_or_else(|error| panic!("{error}\n{}", daemon.logs()));
    let close_id = conn.send("session/close", json!({"sessionId": held}));
    let response = conn.wait("session/prompt", &prompt_id).expect("the prompt answers");
    assert_eq!(
        response["stopReason"], "cancelled",
        "close cancels the prompt: {response}"
    );
    assert_eq!(conn.wait("session/close", &close_id), Ok(json!({})));

    assert_eq!(conn.ok("session/close", json!({"sessionId": first})), json!({}));
    let again = conn.err("session/close", json!({"sessionId": first}));
    assert_not_found(&again, &first);
    let closed_prompt = conn.err(
        "session/prompt",
        json!({"sessionId": first, "prompt": [{"type": "text", "text": "after close"}]}),
    );
    assert_not_found(&closed_prompt, &first);
    let unknown = "session_nope_1700000000000_0123456789abcdef";
    for method in ["session/load", "session/resume"] {
        let error = conn.err(
            method,
            json!({"sessionId": unknown, "cwd": cwd_str(&work), "mcpServers": []}),
        );
        assert_not_found(&error, unknown);
    }
    conn.assert_schema_clean();

    let mut second = Conn::open(&daemon, ClientCapabilities::default(), "is4b");
    second.initialize(json!({}));
    second.client.drain_notifications();
    let loaded = second.ok(
        "session/load",
        json!({"sessionId": first, "cwd": cwd_str(&work), "mcpServers": []}),
    );
    assert!(loaded.is_object(), "{loaded}");
    let replay = session_updates(&second.client.drain_notifications());
    assert!(
        text_of(&replay, "user_message_chunk").contains("IS4_FIRST hello"),
        "load replays the user turn before answering: {replay:?}"
    );
    assert!(
        text_of(&replay, "agent_message_chunk").contains("is4 first reply"),
        "load replays the agent turn before answering: {replay:?}"
    );
    let resumed = second.ok(
        "session/resume",
        json!({"sessionId": tool_session, "cwd": cwd_str(&work), "mcpServers": []}),
    );
    assert!(resumed.is_object(), "{resumed}");
    let resume_updates = session_updates(&second.client.drain_notifications());
    assert!(
        resume_updates.iter().all(|update| !matches!(
            update["sessionUpdate"].as_str(),
            Some(
                "user_message_chunk" | "agent_message_chunk" | "agent_thought_chunk" | "tool_call" | "tool_call_update"
            )
        )),
        "resume never replays: {resume_updates:?}"
    );

    for _ in 0..2 {
        assert_eq!(second.ok("session/delete", json!({"sessionId": first})), json!({}));
    }
    assert_eq!(
        second.ok(
            "session/delete",
            json!({"sessionId": "session_never_1_0123456789abcdef"})
        ),
        json!({})
    );
    let after = second.ok("session/list", json!({"cwd": cwd_str(&work)}));
    assert!(
        after["sessions"]
            .as_array()
            .expect("sessions")
            .iter()
            .all(|info| info["sessionId"] != first.as_str()),
        "a deleted session leaves the list: {after}"
    );
    second.assert_schema_clean();

    // Faithful replay (todo 13): the tool row comes back as a completed
    // tool_call with its input and absolute location, then its result.
    let mut third = Conn::open(&daemon, ClientCapabilities::default(), "is4c");
    third.initialize(json!({}));
    third.client.drain_notifications();
    third.ok(
        "session/load",
        json!({"sessionId": tool_session, "cwd": cwd_str(&work), "mcpServers": []}),
    );
    let replay = session_updates(&third.client.drain_notifications());
    let fixture_path = cwd_str(&fixture);
    let call = replay
        .iter()
        .find(|update| update["sessionUpdate"] == "tool_call")
        .unwrap_or_else(|| panic!("load replays the tool row as a tool_call: {:?}", kinds(&replay)));
    assert_eq!(call["status"], "completed", "{call}");
    assert_eq!(call["kind"], "read", "{call}");
    assert_eq!(call["rawInput"]["file_path"], fixture_path, "{call}");
    assert_eq!(call["locations"], json!([{"path": fixture_path}]), "{call}");
    assert!(
        replay.iter().any(|update| update["sessionUpdate"] == "tool_call_update"
            && update["toolCallId"] == call["toolCallId"]
            && update["status"] == "completed"
            && update.to_string().contains("is4 tool fixture")),
        "the replayed tool result: {replay:?}"
    );
    assert!(
        text_of(&replay, "user_message_chunk").contains("IS4_TOOL"),
        "{replay:?}"
    );
    third.assert_schema_clean();
}

/// IS-6: the turn streams a thought chunk, a plan from the to-do list, a tool
/// call with kind, title, absolute locations and rawInput, a completed edit
/// carrying its diff, message chunks with messageIds, mode/config updates, and
/// notices only for a client that advertised `session.notices`.
#[test]
fn is6_streaming() {
    let daemon = AcpDaemon::start("acp");
    let _dump = LogDump(&daemon);
    let work = work_dir(&daemon);
    let fixture = work.join("is6-fixture.txt");
    std::fs::write(&fixture, "is6 before line\n").expect("fixture");
    let fixture_path = cwd_str(&fixture);
    let mut frames = vec![lifecycle::chat_chunk(
        json!({"role": "assistant", "reasoning_content": "is6 thinking about the edit"}),
        None,
    )];
    frames.extend(function_call_frames(
        "call_is6_todo",
        "todo",
        &json!({"todos": [
            {"content": "is6 edit the fixture", "status": "in_progress", "priority": "high", "id": "1", "confidence": "plausible"},
            {"content": "is6 dropped step", "status": "cancelled", "priority": "low", "id": "2", "confidence": "plausible"}
        ]}),
    ));
    frames.extend(function_call_frames(
        "call_is6_edit",
        "edit",
        &json!({"file_path": fixture_path, "old_string": "is6 before line", "new_string": "is6 after line"}),
    ));
    frames.push(completed());
    daemon.provider.script(
        "IS6_STREAM",
        Script::Frames {
            frames,
            follow_up: ("call_is6_todo".to_string(), "is6 stream complete".to_string()),
        },
    );
    register_output_limit(&daemon, "IS6_LIMIT", "is6 truncated");

    let mut conn = Conn::open(&daemon, ClientCapabilities::default(), "is6a");
    conn.initialize(json!({}));
    conn.client.drain_notifications();
    let session = conn.new_session(&work);
    let commands = conn.await_update("available_commands_update");
    assert!(
        commands["availableCommands"]
            .as_array()
            .is_some_and(|commands| !commands.is_empty()),
        "available commands follow session/new: {commands}"
    );
    let (stop, updates) = conn.prompt_ok(&session, "IS6_STREAM reason, plan, then edit");
    assert_eq!(stop, "end_turn", "{}", daemon.logs());
    let thought = updates
        .iter()
        .find(|update| update["sessionUpdate"] == "agent_thought_chunk")
        .unwrap_or_else(|| panic!("a thought chunk: {:?}", kinds(&updates)));
    assert!(thought["messageId"].is_string(), "{thought}");
    assert!(
        text_of(&updates, "agent_thought_chunk").contains("is6 thinking"),
        "{updates:?}"
    );
    let plan = updates
        .iter()
        .find(|update| update["sessionUpdate"] == "plan")
        .unwrap_or_else(|| panic!("a plan update: {:?}", kinds(&updates)));
    assert_eq!(
        plan["entries"],
        json!([{"content": "is6 edit the fixture", "priority": "high", "status": "in_progress"}]),
        "cancelled entries are left out of the plan: {plan}"
    );
    let call = updates
        .iter()
        .find(|update| update["sessionUpdate"] == "tool_call" && update["kind"] == "edit")
        .unwrap_or_else(|| panic!("an edit tool_call: {updates:?}"));
    assert!(call["title"].as_str().is_some_and(|title| !title.is_empty()), "{call}");
    // The call is announced before its arguments stream in; its input and
    // location then arrive on updates of the same toolCallId.
    let same_call: Vec<&Value> = updates
        .iter()
        .filter(|update| update["toolCallId"] == call["toolCallId"])
        .collect();
    assert!(
        same_call
            .iter()
            .any(|update| update["locations"] == json!([{"path": fixture_path}])),
        "an absolute location for the edited file: {same_call:?}"
    );
    assert!(
        same_call
            .iter()
            .any(|update| update["rawInput"]["file_path"] == fixture_path.as_str()),
        "the call's rawInput: {same_call:?}"
    );
    let diff =
        json!({"type": "diff", "path": fixture_path, "oldText": "is6 before line\n", "newText": "is6 after line\n"});
    assert!(
        updates
            .iter()
            .any(|update| update["sessionUpdate"] == "tool_call_update"
                && update["toolCallId"] == call["toolCallId"]
                && update["status"] == "completed"
                && update["content"]
                    .as_array()
                    .is_some_and(|content| content.contains(&diff))),
        "the completed edit carries its diff: {updates:?}"
    );
    let chunks: Vec<&Value> = updates
        .iter()
        .filter(|update| update["sessionUpdate"] == "agent_message_chunk")
        .collect();
    assert!(!chunks.is_empty(), "{updates:?}");
    assert!(chunks.iter().all(|chunk| chunk["messageId"].is_string()), "{chunks:?}");
    assert!(text_of(&updates, "agent_message_chunk").contains("is6 stream complete"));
    assert_eq!(std::fs::read_to_string(&fixture).expect("fixture"), "is6 after line\n");

    conn.client.drain_notifications();
    conn.set_mode(&session, "auto");
    let mode = conn.await_update("current_mode_update");
    assert_eq!(mode["currentModeId"], "auto", "{mode}");
    let options = conn.await_update("config_option_update");
    assert_eq!(options["configOptions"][0]["currentValue"], "auto", "{options}");

    let limited = conn.new_session(&work);
    let (stop, quiet) = conn.prompt_ok(&limited, "IS6_LIMIT go");
    assert_eq!(stop, "max_tokens");
    let all = session_updates(&conn.client.drain_notifications());
    for kind in ["notice", "compaction_update"] {
        assert!(
            !kinds(&quiet).iter().chain(kinds(&all).iter()).any(|seen| seen == kind),
            "no {kind} without the client capability: {quiet:?}"
        );
    }
    conn.assert_schema_clean();

    let mut noticed = Conn::open(&daemon, ClientCapabilities::default(), "is6b");
    noticed.initialize(json!({"session": {"notices": {}}}));
    let session = noticed.new_session(&work);
    let (stop, updates) = noticed.prompt_ok(&session, "IS6_LIMIT go");
    assert_eq!(stop, "max_tokens");
    assert!(
        updates.iter().any(|update| update["sessionUpdate"] == "notice"),
        "a client that advertised session.notices sees the turn's notice: {:?}",
        kinds(&updates)
    );
    noticed.assert_schema_clean();
}

/// IS-7: in ask-commands, bash raises session/request_permission with the four
/// option kinds and waits for the answer: allow-once runs it, reject-once and a
/// cancelled outcome never do, allow-always is remembered for the session, and
/// a plain file write runs without a prompt.
#[test]
fn is7_permission() {
    let daemon = AcpDaemon::start("acp");
    let _dump = LogDump(&daemon);
    let work = work_dir(&daemon);
    let bash = |tag: &str, product: &str| {
        tool_turn(
            "bash",
            json!({"command": format!("echo is7-$(({product}))-{tag}"), "intent": "is7 permission fixture"}),
            &format!("is7 {tag} done"),
        )
    };
    daemon.provider.script("IS7_REJECT", bash("reject", "5*6"));
    daemon.provider.script("IS7_CANCELLED", bash("cancelled", "4*8"));
    daemon.provider.script("IS7_ALLOW", bash("allow", "5*7"));
    daemon.provider.script("IS7_AGAIN", bash("again", "6*6"));
    daemon.provider.script(
        "IS7_WRITE",
        tool_turn(
            "write",
            json!({"file_path": "is7-write.txt", "content": "is7 written\n"}),
            "is7 write done",
        ),
    );
    let mut conn = Conn::open(&daemon, ClientCapabilities::default(), "is7");
    conn.initialize(json!({}));
    let permissions = |conn: &Conn| conn.client.handlers().permission.requests();

    let session = conn.new_session(&work);
    conn.set_mode(&session, "ask-commands");
    conn.client
        .handlers()
        .permission
        .script([PermissionOutcome::Selected("reject-once".to_string())]);
    let (stop, updates) = conn.prompt_ok(&session, "IS7_REJECT run it");
    assert_eq!(stop, "end_turn");
    let requests = permissions(&conn);
    assert_eq!(requests.len(), 1, "ask-commands asks before bash");
    assert_eq!(requests[0]["sessionId"], session.as_str());
    assert_eq!(requests[0]["toolCall"]["kind"], "execute", "{}", requests[0]);
    assert_eq!(requests[0]["toolCall"]["status"], "pending", "{}", requests[0]);
    let option_kinds: Vec<&str> = requests[0]["options"]
        .as_array()
        .expect("options")
        .iter()
        .filter_map(|option| option["kind"].as_str())
        .collect();
    assert_eq!(
        option_kinds,
        ["allow_once", "allow_always", "reject_once", "reject_always"],
        "{}",
        requests[0]
    );
    assert!(!mentions(&updates, "is7-30-reject"), "a rejected command never runs");
    assert!(
        updates
            .iter()
            .any(|update| update["sessionUpdate"] == "tool_call_update"
                && update["status"] == "failed"
                && update.to_string().contains("denied")),
        "the refused call fails with the denial text: {updates:?}"
    );

    let session = conn.new_session(&work);
    conn.set_mode(&session, "ask-commands");
    conn.client.handlers().permission.script([PermissionOutcome::Cancelled]);
    let (_, updates) = conn.prompt_ok(&session, "IS7_CANCELLED run it");
    assert_eq!(permissions(&conn).len(), 2);
    assert!(!mentions(&updates, "is7-32-cancelled"), "a cancelled outcome rejects");

    let session = conn.new_session(&work);
    conn.set_mode(&session, "ask-commands");
    conn.client
        .handlers()
        .permission
        .script([PermissionOutcome::Selected("allow-once".to_string())]);
    let (_, updates) = conn.prompt_ok(&session, "IS7_ALLOW run it");
    assert_eq!(permissions(&conn).len(), 3);
    assert!(mentions(&updates, "is7-35-allow"), "allow-once runs it: {updates:?}");

    // Two bash calls in one session: the built-in tool turn first, then a
    // scripted one, so the second request is not answered by the first
    // call's scripted follow-up.
    let session = conn.new_session(&work);
    conn.set_mode(&session, "ask-commands");
    conn.client
        .handlers()
        .permission
        .script([PermissionOutcome::Selected("allow-always".to_string())]);
    let (_, updates) = conn.prompt_ok(&session, TOOL_PROMPT);
    assert_eq!(permissions(&conn).len(), 4);
    assert!(mentions(&updates, "t17-tool-ok"), "allow-always runs it: {updates:?}");
    let (_, updates) = conn.prompt_ok(&session, "IS7_AGAIN run it");
    assert_eq!(
        permissions(&conn).len(),
        4,
        "allow-always is remembered for the session"
    );
    assert!(mentions(&updates, "is7-36-again"), "{updates:?}");

    // `ask-commands` maps to the daemon's `write` mode (`src/cli/acp/modes.rs`),
    // and `write` asks before a file mutation that names a path
    // (`packages/docs-site/reference/runtime/tools.mdx`, approval tiers). The gate therefore prompts for
    // this write, and the default scripted handler cancels it.
    let session = conn.new_session(&work);
    conn.set_mode(&session, "ask-commands");
    conn.client.handlers().permission.script([PermissionOutcome::Cancelled]);
    let (stop, updates) = conn.prompt_ok(&session, "IS7_WRITE write it");
    assert_eq!(stop, "end_turn");
    assert_eq!(
        permissions(&conn).len(),
        5,
        "write mode asks before a file mutation that names a path"
    );
    assert!(
        updates
            .iter()
            .any(|update| update["sessionUpdate"] == "tool_call_update"
                && update["status"] == "failed"
                && update["rawOutput"]["error"]
                    .as_str()
                    .is_some_and(|error| error.contains("denied"))),
        "the refused write reports the denial: {updates:?}"
    );
    assert!(!work.join("is7-write.txt").exists(), "a refused write must not land");
    conn.assert_schema_clean();
}
