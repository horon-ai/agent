use super::*;

/// Set an environment variable for one test and restore it on drop.
///
/// Shared with `import_takeover_tests`: the refusal cases there need the same
/// isolated home, and a second copy would be a second thing to keep in step.
pub(super) struct EnvVarGuard {
    key: &'static str,
    prev: Option<std::ffi::OsString>,
}

impl EnvVarGuard {
    pub(super) fn set_path(key: &'static str, value: &std::path::Path) -> Self {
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

#[cfg(target_os = "linux")]
fn linux_process_start_token(pid: u32) -> String {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let close = stat.rfind(')').unwrap();
    stat[close + 2..].split_whitespace().nth(19).unwrap().to_string()
}

#[cfg(target_os = "linux")]
fn write_live_claude_record(
    root: &std::path::Path,
    child: &std::process::Child,
    session_id: &str,
) -> std::path::PathBuf {
    std::fs::create_dir_all(root).unwrap();
    let path = root.join(format!("{}.json", child.id()));
    std::fs::write(
        &path,
        serde_json::json!({
            "pid": child.id(),
            "sessionId": session_id,
            "cwd": "/tmp/project",
            "procStart": linux_process_start_token(child.id()),
            "kind": "interactive",
            "entrypoint": "cli",
            "startedAt": 123,
            "name": "takeover-test",
            "version": "2.1.212"
        })
        .to_string(),
    )
    .unwrap();
    path
}

/// Write a two-message Claude transcript.
///
/// Opens no Claude process, so both this file and `import_takeover_tests` use
/// it on every platform.
pub(super) fn write_claude_transcript(path: &std::path::Path, session_id: &str) {
    std::fs::write(
        path,
        format!(
            "{{\"type\":\"user\",\"uuid\":\"u1\",\"sessionId\":\"{session_id}\",\"cwd\":\"/tmp/project\",\"message\":{{\"role\":\"user\",\"content\":\"preserve this question\"}},\"timestamp\":\"2026-07-17T00:00:00Z\"}}\n{{\"type\":\"assistant\",\"uuid\":\"a1\",\"sessionId\":\"{session_id}\",\"cwd\":\"/tmp/project\",\"message\":{{\"role\":\"assistant\",\"model\":\"claude-opus-4-8\",\"content\":\"preserve this answer\"}},\"timestamp\":\"2026-07-17T00:00:01Z\"}}\n"
        ),
    )
    .unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn explicit_takeover_preserves_history_and_stops_only_matching_process() {
    use std::process::{Command, Stdio};

    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::TempDir::new().unwrap();
    let _home = EnvVarGuard::set_path("HORON_HOME", temp.path());
    let external = temp.path().join("external/.claude");
    let transcript = external.join("projects/demo/takeover-live.jsonl");
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    write_claude_transcript(&transcript, "takeover-live");
    let final_reply = r#"{"type":"assistant","sessionId":"takeover-live","uuid":"a2","parentUuid":"a1","message":{"role":"assistant","content":"flushed on shutdown"}}"#;
    let mut claude = Command::new("sh")
        .args([
            "-c",
            r#"trap 'printf "%s\n" "$2" >> "$1"; exit 0' TERM; echo ready; read -r hold"#,
            "takeover-fixture",
        ])
        .arg(&transcript)
        .arg(final_reply)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let ready = BufReader::new(claude.stdout.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(ready, "ready");
    let mut unrelated = Command::new("sleep")
        .arg("60")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let registry = write_live_claude_record(&external.join("sessions"), &claude, "takeover-live");
    let target = horon_agent_session_types::ResumeTarget::ClaudeCodeSession {
        session_id: "takeover-live".to_string(),
        session_path: transcript.to_string_lossy().to_string(),
    };

    let resolved = take_over_live_claude_session(&target).unwrap();
    let horon_agent_session_types::ResumeTarget::HoronAgentSession { session_id } = resolved else {
        panic!("expected HoronAgent session");
    };
    assert!(session_id.starts_with("session_"));
    claude.wait().unwrap();
    assert!(unrelated.try_wait().unwrap().is_none());
    assert!(!registry.exists());

    let imported = Session::load(&session_id).unwrap();
    // The other agent's session id is no provider handle: every wire here
    // refuses to resume one, so storing it would make the import unusable.
    assert_eq!(imported.provider_session_id, None);
    let visible = imported
        .active_context()
        .iter()
        .flat_map(|message| message.content.iter())
        .filter_map(|block| match block {
            ContentBlock::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(visible.contains("preserve this question"));
    assert!(visible.contains("preserve this answer"));
    assert_eq!(
        imported.active_context().last().unwrap().content_preview(),
        "flushed on shutdown"
    );
    assert_eq!(imported.active_context().len(), 3);

    unrelated.kill().unwrap();
    unrelated.wait().unwrap();
}

/// Regression for silent data loss: the picker hides the imported horon-agent session
/// (any `imported_*` stem) and only shows the external `claude:<id>` entry, so
/// re-selecting a Claude session re-enters `import_session_from_file`. If the
/// user already resumed and continued that imported session inside horon-agent, a
/// blind re-import previously overwrote the snapshot and dropped the horon-agent-side
/// messages. The continuation must be preserved instead.
#[test]
fn test_reimporting_claude_session_preserves_horon_agent_continuation() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::TempDir::new().unwrap();
    let _home = EnvVarGuard::set_path("HORON_HOME", temp.path());

    let project_dir = temp.path().join("external/.claude/projects/demo-project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let transcript_path = project_dir.join("claude-continued.jsonl");
    std::fs::write(
            &transcript_path,
            concat!(
                "{\"type\":\"user\",\"uuid\":\"u1\",\"sessionId\":\"claude-continued\",\"cwd\":\"/tmp/demo-project\",\"message\":{\"role\":\"user\",\"content\":\"original prompt\"},\"timestamp\":\"2026-04-04T12:00:00Z\"}\n",
                "{\"type\":\"assistant\",\"uuid\":\"a1\",\"parentUuid\":\"u1\",\"sessionId\":\"claude-continued\",\"cwd\":\"/tmp/demo-project\",\"message\":{\"role\":\"assistant\",\"content\":\"original reply\"},\"timestamp\":\"2026-04-04T12:01:00Z\"}\n"
            ),
        )
        .unwrap();

    // First selection imports the transcript.
    let imported = import_session_from_file(&transcript_path, "claude-continued").unwrap();
    assert_eq!(imported.active_context().len(), 2);
    let imported_id = imported_claude_code_session_id("claude-continued");

    // User resumes inside horon-agent and appends a horon-agent-only follow-up message.
    let mut session = Session::load(&imported_id).unwrap();
    session.append_stored_message(StoredMessage {
        original_input: None,
        arg_repairs: None,
        degradations: None,
        turn_start: false,
        id: "horon-agent-continuation".to_string(),
        role: Role::User,
        content: vec![ContentBlock::Text {
            text: "horon-agent-only follow up".to_string(),
            cache_control: None,
        }],
        display_role: None,
        timestamp: None,
        tool_duration_ms: None,
        token_usage: None,
    });
    session.save().unwrap();
    assert_eq!(Session::load(&imported_id).unwrap().active_context().len(), 3);

    // Re-selecting the external entry re-enters import; the continuation must survive.
    let resumed = resolve_resume_target_to_horon_agent(&horon_agent_session_types::ResumeTarget::ClaudeCodeSession {
        session_id: "claude-continued".to_string(),
        session_path: transcript_path.to_string_lossy().to_string(),
    })
    .unwrap();
    assert_eq!(
        resumed,
        horon_agent_session_types::ResumeTarget::HoronAgentSession {
            session_id: imported_id.clone(),
        }
    );

    let after = Session::load(&imported_id).unwrap();
    assert_eq!(
        after.active_context().len(),
        3,
        "horon-agent-side continuation must not be clobbered by re-import"
    );
    let preserved = after
        .active_context()
        .iter()
        .flat_map(|m| m.content.iter())
        .any(|block| matches!(block, ContentBlock::Text { text, .. } if text == "horon-agent-only follow up"));
    assert!(preserved, "the horon-agent-only follow up message must be preserved");
}

#[test]
fn a_codex_transcript_keeps_what_its_tools_did() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().unwrap();
    let _home = EnvVarGuard::set_path("HORON_HOME", temp.path());
    let path = temp.path().join("rollout.jsonl");
    let item = |payload: serde_json::Value| serde_json::json!({"timestamp": "2026-01-02T03:04:05Z", "type": "response_item", "payload": payload});
    let lines = [
        serde_json::json!({"type": "session_meta", "payload": {"id": "codex-1", "cwd": "/work"}}),
        item(
            serde_json::json!({"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Fix it"}]}),
        ),
        item(
            serde_json::json!({"type": "function_call", "name": "exec_command", "arguments": "{\"cmd\":\"ls\"}", "call_id": "c1"}),
        ),
        item(
            serde_json::json!({"type": "function_call_output", "call_id": "c1", "output": "{\"output\":\"no such file\",\"metadata\":{\"exit_code\":2}}"}),
        ),
        item(
            serde_json::json!({"type": "custom_tool_call", "name": "apply_patch", "input": "*** Begin Patch", "call_id": "c2"}),
        ),
        item(serde_json::json!({"type": "custom_tool_call_output", "call_id": "c2", "output": "Success. M a.rs"})),
        item(
            serde_json::json!({"type": "local_shell_call", "action": {"command": ["cargo", "check"]}, "call_id": "c3"}),
        ),
        item(
            serde_json::json!({"type": "local_shell_call_output", "call_id": "c3", "output": {"output": "compiled", "metadata": {"exit_code": 0}}}),
        ),
        item(serde_json::json!({"type": "reasoning", "summary": [], "encrypted_content": "x_call\""})),
        item(
            serde_json::json!({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Fixed"}]}),
        ),
    ];
    std::fs::write(&path, lines.map(|line| line.to_string()).join("\n")).unwrap();
    let session = import_codex_session_from_path(&path, None).unwrap();
    let texts: Vec<String> = session
        .history_messages()
        .unwrap()
        .iter()
        .map(|message| imported_message_text(&message.content, false).0)
        .collect();
    assert_eq!(
        texts,
        [
            "Fix it",
            "[Imported tool call: exec_command]\n{\"cmd\":\"ls\"}",
            "[Imported tool error: c1]\nno such file",
            "[Imported tool call: apply_patch]\n\"*** Begin Patch\"",
            "[Imported tool result: c2]\nSuccess. M a.rs",
            "[Imported tool call: shell]\n{\"command\":[\"cargo\",\"check\"]}",
            "[Imported tool result: c3]\ncompiled",
            "Fixed",
        ]
    );
    assert_eq!(session.title.as_deref(), Some("Fix it"));
}
