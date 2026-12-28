use super::turn_mutated_files;
use crate::message::{ContentBlock, Message, Role, StreamEvent, ToolDefinition};
use crate::protocol::{NotificationType, Request, ServerEvent};
use crate::provider::{EventStream, Provider};
use crate::server::{Server, connect_socket};
use anyhow::Result;
use async_stream::stream;
use async_trait::async_trait;
use serde_json::json;
use std::collections::VecDeque;
use std::sync::{
    Arc, Mutex as StdMutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

struct EnvVarGuard {
    key: &'static str,
    prev: Option<std::ffi::OsString>,
}

impl EnvVarGuard {
    fn set_path(key: &'static str, value: &std::path::Path) -> Self {
        let prev = std::env::var_os(key);
        crate::env::set_var(key, value);
        Self { key, prev }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        if let Some(prev) = self.prev.take() {
            crate::env::set_var(self.key, prev);
        } else {
            crate::env::remove_var(self.key);
        }
    }
}

use crate::session::StoredMessage;

fn stored_msg(role: Role, content: Vec<ContentBlock>) -> StoredMessage {
    StoredMessage {
        role,
        content,
        ..Default::default()
    }
}

fn tool_use_msg(id: &str, name: &str, input: serde_json::Value) -> StoredMessage {
    stored_msg(
        Role::Assistant,
        vec![ContentBlock::ToolUse {
            id: id.to_string(),
            name: name.to_string(),
            input,
            thought_signature: None,
        }],
    )
}

fn tool_result_msg(tool_use_id: &str, is_error: Option<bool>) -> StoredMessage {
    stored_msg(
        Role::User,
        vec![ContentBlock::ToolResult {
            tool_use_id: tool_use_id.to_string(),
            content: "ok".to_string(),
            is_error,
            verdict: None,
        }],
    )
}

#[test]
fn turn_mutated_files_detects_only_successful_file_edits_in_current_turn() {
    let prior_edit = vec![
        tool_use_msg("old", "edit", json!({"file_path": "a.rs"})),
        tool_result_msg("old", None),
        stored_msg(
            Role::User,
            vec![ContentBlock::Text {
                text: "read something".to_string(),
                cache_control: None,
            }],
        ),
        tool_use_msg("r1", "read", json!({"file_path": "a.rs"})),
        tool_result_msg("r1", None),
    ];
    assert!(
        !turn_mutated_files(&prior_edit, 2),
        "edits before start_index and read-only calls in this turn must not trigger review"
    );

    let failed_edit = vec![
        tool_use_msg("e1", "edit", json!({"file_path": "a.rs"})),
        tool_result_msg("e1", Some(true)),
    ];
    assert!(
        !turn_mutated_files(&failed_edit, 0),
        "failed edit tool calls must not trigger review"
    );

    let bash_only = vec![
        tool_use_msg("b1", "bash", json!({"command": "git status"})),
        tool_result_msg("b1", None),
    ];
    assert!(
        !turn_mutated_files(&bash_only, 0),
        "plain bash inspection commands must not trigger review"
    );

    for (name, input) in [
        ("write", json!({"file_path": "a.rs"})),
        ("edit", json!({"file_path": "a.rs"})),
        ("apply_patch", json!({"patch": ""})),
        ("batch", json!({"tool_calls": [{"tool": "edit", "parameters": {}}]})),
        ("toolbox", json!({"tool": "ast_edit"})),
    ] {
        let messages = vec![tool_use_msg("m1", name, input), tool_result_msg("m1", Some(false))];
        assert!(
            turn_mutated_files(&messages, 0),
            "successful {name} call must trigger review"
        );
    }
}

#[derive(Clone, Default)]
struct AutoreviewTestProvider {
    main_responses: Arc<StdMutex<VecDeque<Vec<StreamEvent>>>>,
    review_calls: Arc<AtomicUsize>,
}

impl AutoreviewTestProvider {
    fn queue_main(&self, events: Vec<StreamEvent>) {
        self.main_responses.lock().unwrap().push_back(events);
    }

    fn review_calls(&self) -> usize {
        self.review_calls.load(Ordering::SeqCst)
    }
}

fn messages_contain_review_prompt(messages: &[Message]) -> bool {
    messages.iter().any(|message| {
        message.content.iter().any(|block| match block {
            ContentBlock::Text { text, .. } => text.contains("Review the staged, unstaged and untracked changes"),
            _ => false,
        })
    })
}

#[async_trait]
impl Provider for AutoreviewTestProvider {
    async fn complete(
        &self,
        messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        let events = if messages_contain_review_prompt(messages) {
            self.review_calls.fetch_add(1, Ordering::SeqCst);
            vec![
                StreamEvent::TextDelta("Verdict: correct — no defects found.".to_string()),
                StreamEvent::MessageEnd { stop_reason: None },
            ]
        } else {
            self.main_responses.lock().unwrap().pop_front().unwrap_or_default()
        };
        let stream = stream! {
            for event in events {
                yield Ok(event);
            }
        };
        Ok(Box::pin(stream))
    }

    fn name(&self) -> &str {
        "test"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

struct RawTestClient {
    reader: BufReader<crate::transport::ReadHalf>,
    writer: crate::transport::WriteHalf,
    next_id: u64,
}

impl RawTestClient {
    async fn connect(path: &std::path::Path) -> Result<Self> {
        let stream = connect_socket(path).await?;
        let (reader, writer) = stream.into_split();
        Ok(Self {
            reader: BufReader::new(reader),
            writer,
            next_id: 1,
        })
    }

    async fn send(&mut self, request: &Request) -> Result<()> {
        let line = serde_json::to_string(request)? + "\n";
        self.writer.write_all(line.as_bytes()).await?;
        Ok(())
    }

    fn take_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    async fn read_event(&mut self) -> Result<ServerEvent> {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).await?;
        anyhow::ensure!(n > 0, "server disconnected");
        Ok(serde_json::from_str(&line)?)
    }

    async fn subscribe(&mut self, working_dir: &std::path::Path) -> Result<()> {
        let id = self.take_id();
        self.send(&Request::Subscribe {
            id,
            working_dir: Some(working_dir.display().to_string()),
            target_session_id: None,
            client_instance_id: None,
            client_has_local_history: false,
            allow_session_takeover: false,
            crash_on_disconnect: false,
            continue_on_disconnect: false,
            system_prompt: None,
            supports_user_response: false,
            supports_ask_requests: false,
            supports_permission_requests: false,
            terminal_env: Vec::new(),
            acp: None,
            history_message_ids: false,
            a2ui: None,
            fresh_session: true,
            memory_protocol_mode: None,
        })
        .await?;
        loop {
            match self.read_event().await? {
                ServerEvent::Done { id: done_id } if done_id == id => return Ok(()),
                ServerEvent::Error {
                    id: err_id, message, ..
                } if err_id == id => anyhow::bail!("subscribe error: {message}"),
                _ => {}
            }
        }
    }

    async fn runtime_command(&mut self, command: &str, args: &[&str]) -> Result<serde_json::Value> {
        let id = self.take_id();
        self.send(&Request::RuntimeCommand {
            id,
            command: command.to_string(),
            args: args.iter().map(|arg| (*arg).to_string()).collect(),
        })
        .await?;
        loop {
            match self.read_event().await? {
                ServerEvent::RuntimeCommandResult { id: res_id, data, .. } if res_id == id => return Ok(data),
                ServerEvent::Error {
                    id: err_id, message, ..
                } if err_id == id => anyhow::bail!("runtime command error: {message}"),
                _ => {}
            }
        }
    }

    async fn send_message_and_wait_done(&mut self, content: &str) -> Result<Vec<ServerEvent>> {
        let id = self.take_id();
        self.send(&Request::Message {
            id,
            content: content.to_string(),
            images: Vec::new(),
            system_reminder: None,
            active_skill: None,
            no_reply: false,
            expected_run_id: None,
        })
        .await?;
        let mut seen = Vec::new();
        loop {
            let event = self.read_event().await?;
            match &event {
                ServerEvent::Done { id: done_id } if *done_id == id => {
                    seen.push(event);
                    return Ok(seen);
                }
                ServerEvent::Error {
                    id: err_id, message, ..
                } if *err_id == id => anyhow::bail!("message error: {message}"),
                _ => seen.push(event),
            }
        }
    }

    async fn wait_for_review_report(&mut self, prior: &[ServerEvent]) -> Result<String> {
        let extract = |event: &ServerEvent| -> Option<String> {
            match event {
                ServerEvent::Notification {
                    notification_type: NotificationType::Message { .. },
                    message,
                    ..
                } if message.contains("Review by") && message.contains("Verdict: correct") => Some(message.clone()),
                _ => None,
            }
        };
        if let Some(found) = prior.iter().find_map(extract) {
            return Ok(found);
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let event = self.read_event().await?;
                if let Some(found) = extract(&event) {
                    return Ok(found);
                }
            }
        })
        .await
        .map_err(|_| anyhow::anyhow!("timed out waiting for automatic review report"))?
    }
}

fn write_tool_turn_responses(path: &std::path::Path, call_id: &str) -> (Vec<StreamEvent>, Vec<StreamEvent>) {
    let args = serde_json::json!({
        "file_path": path.display().to_string(),
        "content": "updated\n",
    })
    .to_string();
    let first = vec![
        StreamEvent::ToolUseStart {
            id: call_id.to_string(),
            name: "write".to_string(),
        },
        StreamEvent::ToolInputDelta(args),
        StreamEvent::ToolUseEnd,
        StreamEvent::MessageEnd {
            stop_reason: Some("tool_use".to_string()),
        },
    ];
    let second = vec![
        StreamEvent::TextDelta("Wrote the file.".to_string()),
        StreamEvent::MessageEnd { stop_reason: None },
    ];
    (first, second)
}

#[test]
fn autoreview_command_and_config_start_reviewer_only_after_file_edits() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("isolated server directory");
    let _home = EnvVarGuard::set_path("HORON_HOME", temp.path());
    let _runtime_dir = EnvVarGuard::set_path("HORON_AGENT_RUNTIME_DIR", temp.path());
    let socket = temp.path().join("autoreview.sock");
    let _socket = EnvVarGuard::set_path("HORON_AGENT_SOCKET", &socket);
    std::fs::write(temp.path().join("config.toml"), "[tools]\napproval_mode = \"yolo\"\n").expect("write config");
    crate::config::invalidate_config_cache();

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(20), async {
            let test_provider = AutoreviewTestProvider::default();
            let provider: Arc<dyn Provider> = Arc::new(test_provider.clone());
            let server = Server::new_with_paths(
                provider.clone(),
                socket.clone(),
                temp.path().join("autoreview-debug.sock"),
            );
            let server_task = tokio::spawn(async move { server.run().await });

            let mut client = loop {
                if let Ok(client) = RawTestClient::connect(&socket).await {
                    break client;
                }
                assert!(!server_task.is_finished(), "isolated server exited at startup");
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            client.subscribe(temp.path()).await.expect("subscribe");

            // 1. Enable /autoreview on and confirm the stale disclaimer hint is gone.
            let enabled = client
                .runtime_command("autoreview", &["on"])
                .await
                .expect("/autoreview on");
            assert_eq!(enabled["enabled"], true);
            assert!(
                enabled.get("hint").is_none(),
                "/autoreview should no longer say reviews never start: {enabled}"
            );

            // 2. Editing turn triggers automatic review and delivers its report.
            let (call_1, reply_1) = write_tool_turn_responses(&temp.path().join("a.txt"), "write_1");
            test_provider.queue_main(call_1);
            test_provider.queue_main(reply_1);
            let events = client
                .send_message_and_wait_done("create a.txt")
                .await
                .expect("editing turn");
            let report = client
                .wait_for_review_report(&events)
                .await
                .expect("automatic review report");
            assert!(report.contains("Verdict: correct"), "{report}");
            // Give any accidental recursive spawn a moment to surface.
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(
                test_provider.review_calls(),
                1,
                "exactly one automatic review should run (no recursion)"
            );

            // 3. Read-only turn while /autoreview on must not start a review.
            test_provider.queue_main(vec![
                StreamEvent::TextDelta("Just answering.".to_string()),
                StreamEvent::MessageEnd { stop_reason: None },
            ]);
            client
                .send_message_and_wait_done("explain something")
                .await
                .expect("read-only turn");
            tokio::time::sleep(Duration::from_millis(150)).await;
            assert_eq!(
                test_provider.review_calls(),
                1,
                "read-only turn must not start an automatic review"
            );

            // 4. Turning /autoreview off suppresses reviews even on editing turns.
            let disabled = client
                .runtime_command("autoreview", &["off"])
                .await
                .expect("/autoreview off");
            assert_eq!(disabled["enabled"], false);
            let (call_2, reply_2) = write_tool_turn_responses(&temp.path().join("b.txt"), "write_2");
            test_provider.queue_main(call_2);
            test_provider.queue_main(reply_2);
            client
                .send_message_and_wait_done("create b.txt")
                .await
                .expect("editing turn while off");
            tokio::time::sleep(Duration::from_millis(150)).await;
            assert_eq!(
                test_provider.review_calls(),
                1,
                "/autoreview off must prevent automatic review"
            );

            // 5. [autoreview] enabled = true in config starts review on a fresh session.
            std::fs::write(
                temp.path().join("config.toml"),
                "[tools]\napproval_mode = \"yolo\"\n[autoreview]\nenabled = true\n",
            )
            .expect("write config with autoreview enabled");
            crate::config::invalidate_config_cache();

            let mut fresh = RawTestClient::connect(&socket).await.expect("connect fresh");
            fresh.subscribe(temp.path()).await.expect("subscribe fresh");
            let (call_3, reply_3) = write_tool_turn_responses(&temp.path().join("c.txt"), "write_3");
            test_provider.queue_main(call_3);
            test_provider.queue_main(reply_3);
            let fresh_events = fresh
                .send_message_and_wait_done("create c.txt")
                .await
                .expect("config-enabled editing turn");
            let fresh_report = fresh
                .wait_for_review_report(&fresh_events)
                .await
                .expect("config-enabled automatic review report");
            assert!(fresh_report.contains("Verdict: correct"), "{fresh_report}");
            assert_eq!(
                test_provider.review_calls(),
                2,
                "[autoreview] enabled = true must start automatic review on a fresh session"
            );

            drop(fresh);
            drop(client);
            server_task.abort();
            let _ = server_task.await;
        })
        .await
        .expect("autoreview integration test deadline");
    });
}
