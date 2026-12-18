#![cfg(unix)]
//! ACP v1 test infrastructure: the vendored schema validator, the mock client
//! parser, the committed fixtures and the scripted provider turns.

#[path = "support/acp_client.rs"]
mod acp_client;
#[path = "support/acp_daemon.rs"]
mod acp_daemon;
#[path = "support/acp_schema.rs"]
mod acp_schema;
#[path = "support/lifecycle.rs"]
mod lifecycle;

use acp_client::{AcpClient, AcpClientError, AcpClientOptions, ClientCapabilities, PermissionOutcome};
use acp_schema::{Direction, FrameValidator};
use lifecycle::Script;
use serde_json::{Value, json};
use std::time::Duration;

/// Printed only when the scripted bash call actually ran: the command text
/// carries `$((6*7))`, never `42`.
const T11_BASH_RAN: &str = "t11-42-ran";
const T11_WAIT: Duration = Duration::from_secs(120);

fn t11_bash_script() -> Script {
    Script::ToolCall {
        name: "bash".to_string(),
        arguments_json: json!({"command": "echo t11-$((6*7))-ran", "intent": "t11 permission fixture"}).to_string(),
        follow_up: "t11 bash turn complete".to_string(),
    }
}

/// One ACP client against a daemon backed by the scripted provider, with every request it
/// sends recorded so the whole stdout can be schema-validated afterwards.
struct T11Run {
    daemon: acp_daemon::AcpDaemon,
    client: AcpClient,
    session_id: String,
    work: std::path::PathBuf,
    sent: Vec<(Value, String)>,
}

impl T11Run {
    fn start(config_approval_mode: Option<&str>) -> Self {
        Self::start_with(config_approval_mode, ClientCapabilities::default())
    }

    fn start_with(config_approval_mode: Option<&str>, capabilities: ClientCapabilities) -> Self {
        let mut daemon = acp_daemon::AcpDaemon::start("acp");
        if let Some(mode) = config_approval_mode {
            let config_path = daemon.home.join("config.toml");
            let mut config = std::fs::read_to_string(&config_path).expect("daemon config");
            assert!(!config.contains("[tools]"), "{config}");
            config.push_str(&format!("\n[tools]\napproval_mode = \"{mode}\"\n"));
            std::fs::write(&config_path, config).expect("write daemon config");
            daemon.restart();
        }
        let work = daemon.root.join("work");
        std::fs::create_dir_all(&work).expect("work dir");
        for needle in [
            "T11_BASH_DEFAULT",
            "T11_BASH_REJECT",
            "T11_BASH_UNKNOWN",
            "T11_BASH_ALLOW",
            "T11_BASH_AUTO",
            "T11_BASH_HOLD",
        ] {
            daemon.provider.script(needle, t11_bash_script());
        }
        daemon.provider.script(
            "T11_WRITE",
            Script::ToolCall {
                name: "write".to_string(),
                arguments_json: json!({"file_path": "t11-write.txt", "content": "t11 written\n"}).to_string(),
                follow_up: "t11 write turn complete".to_string(),
            },
        );
        let client = AcpClient::spawn(AcpClientOptions::new(daemon.env_pairs()).capabilities(capabilities));
        let mut run = Self {
            daemon,
            client,
            session_id: String::new(),
            work,
            sent: Vec::new(),
        };
        run.call(
            "initialize",
            json!({"protocolVersion": 1, "clientCapabilities": capabilities.to_json()}),
        );
        run.new_session();
        run
    }

    /// A fresh session per scripted turn: the scripted provider answers any
    /// request whose history carries an earlier call's output with that
    /// call's follow-up text, so a second tool turn needs an empty history.
    fn new_session(&mut self) {
        let work = self.work.to_str().expect("a work path").to_string();
        let created = self.call("session/new", json!({"cwd": work, "mcpServers": []}));
        assert_eq!(created["modes"]["currentModeId"], "default", "{created}");
        let mode_ids: Vec<&str> = created["modes"]["availableModes"]
            .as_array()
            .expect("availableModes")
            .iter()
            .map(|mode| mode["id"].as_str().expect("a mode id"))
            .collect();
        assert_eq!(mode_ids, ["default", "ask-commands", "auto"], "{created}");
        assert_eq!(created["configOptions"][0]["id"], "mode", "{created}");
        assert_eq!(created["configOptions"][0]["currentValue"], "default", "{created}");
        self.session_id = created["sessionId"].as_str().expect("a session id").to_string();
    }

    fn send(&mut self, method: &str, params: Value) -> Value {
        let id = json!(self.client.next_id());
        self.sent.push((id.clone(), method.to_string()));
        self.client
            .send_request(id.clone(), method, params)
            .expect("send a request");
        id
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params);
        self.client
            .await_response(method, &id, T11_WAIT)
            .unwrap_or_else(|error| panic!("{method}: {error}\n{}", self.daemon.logs()))
    }

    /// Prompt and return the stop reason with the notifications of the turn.
    fn prompt(&mut self, text: &str) -> (String, Vec<Value>) {
        let params = json!({"sessionId": self.session_id, "prompt": [{"type": "text", "text": text}]});
        let result = self.call("session/prompt", params);
        let stop = result["stopReason"].as_str().expect("a stop reason").to_string();
        (stop, self.client.drain_notifications())
    }

    fn set_mode(&mut self, mode_id: &str) {
        let params = json!({"sessionId": self.session_id, "modeId": mode_id});
        assert_eq!(self.call("session/set_mode", params), json!({}));
    }

    /// The next `session/update` of kind `kind`, skipping others.
    fn next_update(&mut self, kind: &str) -> Value {
        loop {
            let note = self
                .client
                .next_notification(T11_WAIT)
                .unwrap_or_else(|error| panic!("waiting for {kind}: {error}"));
            if note["params"]["update"]["sessionUpdate"] == kind {
                return note["params"]["update"].clone();
            }
        }
    }

    fn permission_requests(&self) -> usize {
        self.client.handlers().permission.requests().len()
    }

    /// Validate every stdout line against the vendored schema and print it.
    fn validate_frames(&self, label: &str) -> usize {
        let lines = self.client.stdout_lines();
        let mut validator = FrameValidator::new(Direction::AgentToClient);
        for (id, method) in &self.sent {
            validator.note_request(id, method);
        }
        let mut violations = 0;
        for line in &lines {
            eprintln!("{label}-FRAME {line}");
            let value: Value = serde_json::from_str(line).expect("every stdout line is JSON");
            for violation in validator.validate(&value) {
                violations += 1;
                eprintln!("{label}-VIOLATION {violation} in {line}");
            }
        }
        eprintln!("{label}-SCHEMA frames={} violations={violations}", lines.len());
        violations
    }
}

fn mentions(notifications: &[Value], needle: &str) -> bool {
    notifications.iter().any(|note| note.to_string().contains(needle))
}

/// IS-7/IS-8 against a real daemon: the three modes gate a bash call exactly as
/// the approval gate behaves, a rejected or unknown answer never runs it, and
/// every stdout frame of the run is valid against the v1.32.0 schema.
#[test]
fn acp_permission_modes_real_daemon() {
    let mut run = T11Run::start(None);

    let (stop, updates) = run.prompt("T11_BASH_DEFAULT run it");
    assert_eq!(stop, "end_turn");
    assert_eq!(
        run.permission_requests(),
        0,
        "default follows the daemon config (approval off)"
    );
    assert!(mentions(&updates, T11_BASH_RAN), "{updates:?}\n{}", run.daemon.logs());

    run.new_session();
    run.set_mode("ask-commands");
    let mode_update = run.next_update("current_mode_update");
    assert_eq!(mode_update["currentModeId"], "ask-commands", "{mode_update}");
    let options_update = run.next_update("config_option_update");
    assert_eq!(
        options_update["configOptions"][0]["currentValue"], "ask-commands",
        "{options_update}"
    );
    run.client
        .handlers()
        .permission
        .script([PermissionOutcome::Selected("reject-once".to_string())]);
    let (stop, updates) = run.prompt("T11_BASH_REJECT run it");
    assert_eq!(stop, "end_turn");
    let requests = run.client.handlers().permission.requests();
    assert_eq!(requests.len(), 1, "ask-commands asks before bash");
    assert_eq!(requests[0]["sessionId"], run.session_id.as_str());
    assert_eq!(requests[0]["toolCall"]["kind"], "execute", "{}", requests[0]);
    assert_eq!(requests[0]["toolCall"]["status"], "pending");
    assert!(
        !mentions(&updates, T11_BASH_RAN),
        "a rejected command never runs: {updates:?}"
    );
    assert!(
        updates.iter().any(|note| {
            let update = &note["params"]["update"];
            update["sessionUpdate"] == "tool_call_update"
                && update["status"] == "failed"
                && update.to_string().contains("denied")
        }),
        "the refused call fails with the denial text: {updates:?}"
    );

    run.new_session();
    run.set_mode("ask-commands");
    run.client
        .handlers()
        .permission
        .script([PermissionOutcome::Selected("allow".to_string())]);
    let (_, updates) = run.prompt("T11_BASH_UNKNOWN run it");
    assert_eq!(run.permission_requests(), 2);
    assert!(
        !mentions(&updates, T11_BASH_RAN),
        "an unknown optionId never approves: {updates:?}"
    );

    run.new_session();
    run.set_mode("ask-commands");
    run.client
        .handlers()
        .permission
        .script([PermissionOutcome::Selected("allow-once".to_string())]);
    let (_, updates) = run.prompt("T11_BASH_ALLOW run it");
    assert_eq!(run.permission_requests(), 3);
    assert!(
        mentions(&updates, T11_BASH_RAN),
        "allow-once runs the command: {updates:?}"
    );

    run.new_session();
    run.set_mode("ask-commands");
    let (_, _) = run.prompt("T11_WRITE write the file");
    assert_eq!(run.permission_requests(), 4, "ask-commands asks before a file mutation");
    assert_eq!(
        std::fs::read_to_string(run.work.join("t11-write.txt")).expect("the write ran"),
        "t11 written\n"
    );

    run.new_session();
    let session_id = run.session_id.clone();
    let options = run.call(
        "session/set_config_option",
        json!({"sessionId": session_id, "configId": "mode", "value": "auto"}),
    );
    assert_eq!(options["configOptions"][0]["currentValue"], "auto", "{options}");
    let (_, updates) = run.prompt("T11_BASH_AUTO run it");
    assert_eq!(
        run.permission_requests(),
        4,
        "auto never asks: the count is the four before the switch, unchanged"
    );
    assert!(mentions(&updates, T11_BASH_RAN), "{updates:?}");

    let unknown = run
        .client
        .request("session/set_mode", json!({"sessionId": session_id, "modeId": "plan"}));
    assert!(
        matches!(&unknown, Err(AcpClientError::Rpc { error, .. }) if error["code"] == json!(-32602)),
        "{unknown:?}"
    );
    assert_eq!(run.validate_frames("T11"), 0);
}
