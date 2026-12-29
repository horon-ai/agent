use super::*;

struct Restore(Option<std::ffi::OsString>);

impl Drop for Restore {
    fn drop(&mut self) {
        match &self.0 {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::Config::invalidate_cache();
    }
}

/// `/memory off` and `/memory backend` say "this session", which a restart of
/// the server or another client opening the session does not end.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn the_memory_choice_of_a_session_outlives_its_agent() {
    use crate::config::MemoryBackendKind::{Local, Off, Wiki};
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _restore = Restore(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", home.path());
    std::fs::write(home.path().join("config.toml"), "[memory]\nbackend = \"wiki\"\n").unwrap();
    crate::config::Config::invalidate_cache();
    let new_agent = || Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    let mut agent = new_agent();
    let text = "hi".to_string();
    agent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text,
            cache_control: None,
        }],
    );
    let id = agent.session_id().to_string();
    for (command, expected) in [
        ("off", Off),
        ("on", Wiki),
        ("backend local", Local),
        ("off", Off),
        ("on", Local),
    ] {
        let args: Vec<String> = command.split(' ').map(str::to_string).collect();
        agent.handle_memory_command(&args).await.unwrap();
        assert_eq!(agent.effective_memory_backend(), expected, "{command}");
        drop(agent);
        let stored = Session::load(&id).unwrap();
        let restarted = Agent::new_with_session(Arc::new(BoundSavedAccountProvider), Registry::empty(), stored, None);
        let after = "after a restart";
        assert_eq!(restarted.effective_memory_backend(), expected, "{command} {after}");
        drop(restarted);
        agent = new_agent();
        agent.restore_session(&id).unwrap();
        let after = "in another client";
        assert_eq!(agent.effective_memory_backend(), expected, "{command} {after}");
    }
    // The choice is the session's own.
    assert_eq!(new_agent().effective_memory_backend(), Wiki);
}

/// The policy of a session lives in the server; the session itself brings it back.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn the_trim_of_a_session_outlives_the_server_and_goes_with_a_fork() {
    use crate::agent::tool_result_trim::{clear_policy, policy_for};
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _restore = Restore(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", home.path());
    crate::config::Config::invalidate_cache();
    let mut agent = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    let id = agent.session_id().to_string();
    let text = "hi".to_string();
    let hi = ContentBlock::Text {
        text,
        cache_control: None,
    };
    agent.add_message(Role::User, vec![hi]);
    let limit = |id: &str| policy_for(id).map(|policy| policy.max_chars);
    let reopen = || {
        clear_policy(&id);
        let stored = Session::load(&id).unwrap();
        Agent::new_with_session(Arc::new(BoundSavedAccountProvider), Registry::empty(), stored, None)
    };
    agent.trim_command(&["apply".to_string(), "900".to_string()]).unwrap();
    drop(agent);
    let mut agent = reopen();
    assert_eq!(limit(&id), Some(900));
    let mut child = Session::create(None, None);
    child.inherit_choices(&agent.session);
    assert_eq!(child.trim_chars, Some(900));

    agent.trim_command(&["off".to_string()]).unwrap();
    drop(agent);
    let reopened = reopen();
    assert_eq!(limit(&id), None);
    drop(reopened);
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn trim_choice_persists_before_first_message_resyncs_on_rewind_fork_and_clears_on_drop() {
    use crate::agent::tool_result_trim::{TrimPolicy, policy_for, set_policy};
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _restore = Restore(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", home.path());
    crate::config::Config::invalidate_cache();
    let limit = |id: &str| policy_for(id).map(|policy| policy.max_chars);

    // 1. `/trim apply` on a fresh 0-message session persists to disk and clears from memory on drop.
    let mut agent = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    let id = agent.session_id().to_string();
    agent.trim_command(&["apply".to_string(), "900".to_string()]).unwrap();
    assert_eq!(limit(&id), Some(900));
    drop(agent);
    assert_eq!(limit(&id), None, "dropping the owner releases the in-memory policy");

    let stored = Session::load(&id).unwrap();
    assert_eq!(stored.trim_chars, Some(900));
    let agent = Agent::new_with_session(Arc::new(BoundSavedAccountProvider), Registry::empty(), stored, None);
    assert_eq!(limit(&id), Some(900));

    // A successor for the same session ID must not have its policy wiped when the older agent drops.
    let successor_stored = Session::load(&id).unwrap();
    let successor = Agent::new_with_session(
        Arc::new(BoundSavedAccountProvider),
        Registry::empty(),
        successor_stored,
        None,
    );
    drop(agent);
    assert_eq!(limit(&id), Some(900));

    // 2. Reopening with an out-of-range or absent trim clears any stale in-memory policy.
    set_policy(&id, TrimPolicy::new(1_200).unwrap());
    let mut tampered = Session::load(&id).unwrap();
    tampered.trim_chars = Some(50);
    let cleaned = Agent::new_with_session(Arc::new(BoundSavedAccountProvider), Registry::empty(), tampered, None);
    assert_eq!(cleaned.session.trim_chars, None);
    assert_eq!(limit(&id), None);
    drop(cleaned);
    drop(successor);

    // 3. `/rewind` and `undo_rewind` resync the live trim policy to the selected event head.
    let mut rw = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    let rw_id = rw.session_id().to_string();
    let text = |s: &str| {
        vec![ContentBlock::Text {
            text: s.to_string(),
            cache_control: None,
        }]
    };
    rw.add_message(Role::User, text("first"));
    rw.add_message(Role::Assistant, text("answer one"));
    rw.save_session().unwrap();
    rw.trim_command(&["apply".to_string(), "850".to_string()]).unwrap();
    rw.add_message(Role::User, text("second"));
    rw.add_message(Role::Assistant, text("answer two"));
    rw.save_session().unwrap();
    assert_eq!(limit(&rw_id), Some(850));

    rw.rewind_to_message(1).unwrap();
    assert_eq!(rw.session.trim_chars, None);
    assert_eq!(limit(&rw_id), None);

    rw.undo_rewind().unwrap();
    assert_eq!(rw.session.trim_chars, Some(850));
    assert_eq!(limit(&rw_id), Some(850));

    // 4. Consult fork (`install_forked_transcript`) inherits `trim_chars` and adopts it.
    let mut consult_child = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    let child_id = consult_child.session_id().to_string();
    consult_child.install_forked_transcript(&rw.session).unwrap();
    assert_eq!(consult_child.session.trim_chars, Some(850));
    assert_eq!(limit(&child_id), Some(850));
}

/// A resumed session hides credentials and gives them back to its tools as a
/// new one does. What it read before it was closed is gone, and then a call
/// must not act on the placeholder.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_resumed_session_never_writes_the_placeholder_of_a_hidden_value() {
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _restore = Restore(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", home.path());
    let config = "[tools]\nprofile = \"core\"\nsecrets_mode = \"obfuscate\"\n";
    std::fs::write(home.path().join("config.toml"), config).unwrap();
    crate::config::Config::invalidate_cache();
    let provider: Arc<dyn Provider> = Arc::new(BoundSavedAccountProvider);
    let mut stored = Session::create(None, None);
    let text = "hi".to_string();
    let hi = ContentBlock::Text {
        text,
        cache_control: None,
    };
    stored.add_message(Role::User, vec![hi]);
    stored.save().unwrap();
    let registry = Registry::new(provider.clone()).await;
    let mut agent = Agent::new(provider, registry.clone());
    agent.restore_session(&stored.id).unwrap();

    let path = home.path().join("out.env");
    let write = async |content: &str| {
        let ctx = crate::tool::ToolContext {
            session_id: stored.id.clone(),
            message_id: "message".into(),
            tool_call_id: "call".into(),
            working_dir: Some(home.path().to_path_buf()),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: crate::tool::ToolExecutionMode::Direct,
        };
        let input = serde_json::json!({"file_path": path, "content": content});
        registry.execute("write", input, ctx).await.map(|_| ())
    };
    let refused = write("KEY=«SECRET:github:AAAABBBBCCCC»").await.unwrap_err();
    assert!(refused.to_string().contains("once more"), "{refused}");
    assert!(!path.exists());

    // A lost placeholder in UI-only `intent` must not block a write/recovery call.
    let intent_ctx = || crate::tool::ToolContext {
        session_id: stored.id.clone(),
        message_id: "message".into(),
        tool_call_id: "call".into(),
        working_dir: Some(home.path().to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::tool::ToolExecutionMode::Direct,
    };
    registry
        .execute(
            "write",
            serde_json::json!({
                "file_path": path,
                "content": "clean",
                "intent": "re-read «SECRET:github:AAAABBBBCCCC»"
            }),
            intent_ctx(),
        )
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap().trim_end(), "clean");

    // Read-only `toolbox` calls are not blocked by the wrapper's synthetic write effect,
    // while writing through `toolbox` is still refused by the target tool's gate.
    registry
        .execute(
            "toolbox",
            serde_json::json!({
                "action": "run",
                "tool": "agentgrep",
                "args": {"pattern": "«SECRET:github:AAAABBBBCCCC»", "path": home.path()}
            }),
            intent_ctx(),
        )
        .await
        .unwrap();
    let toolbox_write_err = registry
        .execute(
            "toolbox",
            serde_json::json!({
                "action": "run",
                "tool": "write",
                "args": {"file_path": path, "content": "KEY=«SECRET:github:AAAABBBBCCCC»"}
            }),
            intent_ctx(),
        )
        .await
        .unwrap_err();
    assert!(
        toolbox_write_err.to_string().contains("once more"),
        "{toolbox_write_err}"
    );

    // `yield` refuses lost placeholders even though its effects are read-only.
    registry
        .register(
            "yield".to_string(),
            Arc::new(crate::tool::yield_result::YieldTool::new(&serde_json::json!({
                "type": "object"
            }))),
        )
        .await;
    crate::tool::allow_session_tool(&stored.id, "yield");
    let yield_err = registry
        .execute(
            "yield",
            serde_json::json!({"data": {"token": "«SECRET:github:AAAABBBBCCCC»"}}),
            intent_ctx(),
        )
        .await
        .unwrap_err();
    assert!(yield_err.to_string().contains("once more"), "{yield_err}");

    // Restoring the same session ID twice preserves its live vault.
    agent.restore_session(&stored.id).unwrap();
    let secret = format!("ghp_{}", "a1B2c3".repeat(6));
    let mode = crate::config::SecretsMode::Obfuscate;
    let hidden = crate::secrets::mask_for_history(&secret, &stored.id, mode);
    assert!(hidden.contains("«SECRET:"), "{hidden}");
    write(&hidden).await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap().trim_end(), secret);
}

/// The model has seen its own `cd`, so a session goes on where its shell was.
#[test]
fn the_shell_of_a_session_goes_on_where_it_was_until_the_session_moves() {
    use crate::session::ShellDir;
    use crate::tool::bash::shell_dir;
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _restore = Restore(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", home.path());
    crate::config::Config::invalidate_cache();
    let mut agent = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    let id = agent.session_id().to_string();
    let text = |s: &str| {
        vec![ContentBlock::Text {
            text: s.to_string(),
            cache_control: None,
        }]
    };
    agent.add_message(Role::User, text("hi"));
    agent.set_working_dir("/work");
    shell_dir::remember(&id, "/work/sub".into());
    agent.save_session().unwrap();
    drop(agent);
    assert_eq!(shell_dir::of(&id), None, "dropping the owner releases shell_dir");

    let reopen = || {
        let stored = Session::load(&id).unwrap();
        Agent::new_with_session(Arc::new(BoundSavedAccountProvider), Registry::empty(), stored, None)
    };
    let agent = reopen();
    assert_eq!(shell_dir::of(&id), Some("/work/sub".into()));
    let mut fork = Session::create(None, None);
    fork.inherit_choices(&agent.session);
    assert_eq!(fork.shell_dir, agent.session.shell_dir);

    // A successor for the same session keeps its shell_dir when the older agent drops.
    let successor = reopen();
    drop(agent);
    assert_eq!(shell_dir::of(&id), Some("/work/sub".into()));
    drop(successor);

    // Another project, by the client and by an edit of the stored session.
    let mut agent = reopen();
    agent.set_working_dir("/elsewhere");
    assert_eq!(shell_dir::of(&id), None);
    assert_eq!(agent.session.shell_dir, None);
    agent.set_working_dir("/work");
    shell_dir::remember(&id, "/work/sub".into());
    agent.save_session().unwrap();
    drop(agent);

    // Stale in-memory shell_dir must be cleared on reopen under a moved working_dir
    // and must never be persisted under the new root.
    shell_dir::remember(&id, "/work/sub".into());
    let mut stored = Session::load(&id).unwrap();
    stored.working_dir = Some("/moved".into());
    stored.save().unwrap();
    let mut moved = reopen();
    assert_eq!(shell_dir::of(&id), None);
    assert_eq!(moved.session.shell_dir, None);
    moved.save_session().unwrap();
    assert_eq!(Session::load(&id).unwrap().shell_dir, None);

    // The same while the agent has the session open: reattach/pre-turn sync sees
    // the moved folder and clears stale shell_dir even before the next message.
    shell_dir::remember(&id, "/moved/sub".into());
    let mut stored = Session::load(&id).unwrap();
    stored.working_dir = Some("/work".into());
    stored.save().unwrap();
    drop(stored);
    moved.sync_outside_metadata();
    assert_eq!(moved.working_dir(), Some("/work"));
    assert_eq!(shell_dir::of(&id), None);
    moved.add_message(Role::User, text("go on"));
    moved.save_session().unwrap();
    assert_eq!(moved.working_dir(), Some("/work"));
    assert_eq!(shell_dir::of(&id), None);
    drop(moved);

    // A tampered relative shell_dir is rejected and cleared by adopt.
    let mut tampered = Session::load(&id).unwrap();
    tampered.working_dir = Some("/work".into());
    tampered.shell_dir = Some(ShellDir {
        root: "/work".into(),
        dir: ".".into(),
    });
    let cleaned = Agent::new_with_session(Arc::new(BoundSavedAccountProvider), Registry::empty(), tampered, None);
    assert_eq!(shell_dir::of(&id), None);
    assert_eq!(cleaned.session.shell_dir, None);
    drop(cleaned);

    // `/rewind`, `undo_rewind`, and `/clear` resync shell_dir without clobbering disk.
    let mut rw = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    let rw_id = rw.session_id().to_string();
    rw.set_working_dir("/work");
    rw.add_message(Role::User, text("first"));
    rw.add_message(Role::Assistant, text("answer one"));
    rw.save_session().unwrap();
    shell_dir::remember(&rw_id, "/work/later".into());
    rw.add_message(Role::User, text("second"));
    rw.add_message(Role::Assistant, text("answer two"));
    rw.save_session().unwrap();
    assert_eq!(shell_dir::of(&rw_id), Some("/work/later".into()));

    rw.rewind_to_message(1).unwrap();
    assert_eq!(shell_dir::of(&rw_id), None);
    assert_eq!(rw.session.shell_dir, None);
    assert_eq!(Session::load(&rw_id).unwrap().shell_dir, None);

    rw.undo_rewind().unwrap();
    assert_eq!(shell_dir::of(&rw_id), Some("/work/later".into()));
    assert_eq!(
        rw.session.shell_dir,
        Some(ShellDir {
            root: "/work".into(),
            dir: "/work/later".into(),
        })
    );

    rw.clear_session_branch().unwrap();
    assert_eq!(shell_dir::of(&rw_id), None);
    assert_eq!(rw.session.shell_dir, None);
}

#[tokio::test]
async fn renderer_rewind_undo_and_restart_keep_original_events() {
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _restore = Restore(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", home.path());
    crate::config::Config::invalidate_cache();
    let mut agent = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    let text = |value: &str| {
        vec![ContentBlock::Text {
            text: value.into(),
            cache_control: None,
        }]
    };
    agent.add_message(Role::User, text("question one"));
    agent.add_message(
        Role::Assistant,
        vec![ContentBlock::ToolUse {
            id: "rewind-tool".into(),
            name: "read".into(),
            input: serde_json::json!({}),
            thought_signature: None,
        }],
    );
    agent.add_message(
        Role::User,
        vec![ContentBlock::ToolResult {
            tool_use_id: "rewind-tool".into(),
            content: "original tool result".into(),
            is_error: None,
            verdict: None,
        }],
    );
    agent.add_message(Role::Assistant, text("answer one"));
    agent.add_message(Role::User, text("question two"));
    agent.add_message(Role::Assistant, text("answer two"));
    agent.session.save().unwrap();
    let original = std::fs::read(agent.session.event_log_path().unwrap()).unwrap();
    assert_eq!(agent.rewind_to_message(3).unwrap(), 1);
    assert_eq!(agent.last_message_text(), Some("question two"));
    assert_eq!(agent.undo_rewind().unwrap(), 1);
    assert_eq!(agent.last_message_text(), Some("answer two"));
    assert_eq!(agent.rewind_to_message(1).unwrap(), 3);
    assert_eq!(agent.last_message_text(), Some("question one"));
    let restarted = Session::load(agent.session_id()).unwrap();
    assert_eq!(restarted.rewind_target_count(), 1);
    assert!(
        std::fs::read(restarted.event_log_path().unwrap())
            .unwrap()
            .starts_with(&original)
    );
}

/// A live turn must finish even when the ambient runner records a resume
/// marker and the phone reads status while the turn is running.
///
/// This is the harness-level shape of the QA defect: a turn parked on an
/// approval keeps its session facade open, the runner appends a
/// `resume_key` marker through the real writer, the status path reads the
/// session (`Session::load_startup_stub`, what the daemon answers
/// `agent.session.status` with), and the turn then writes its final answer.
///
/// Before the fix the final write returned
/// `SourceConflict: session originals changed since this facade was loaded`
/// and the answer the model had already produced was dropped. The assertions
/// are on that outcome, not on the marker's bookkeeping.
#[tokio::test]
async fn a_live_turn_keeps_its_answer_across_a_resume_marker_and_status_reads() {
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let previous = std::env::var_os("HORON_HOME");
    crate::env::set_var("HORON_HOME", home.path());
    crate::config::Config::invalidate_cache();
    let text = |s: &str| {
        vec![ContentBlock::Text {
            text: s.into(),
            cache_control: None,
        }]
    };

    let mut session = Session::create_with_id("live_turn_marker".into(), None, None);
    session.provider_key = Some("openai".into());
    session.model = Some("test".into());
    session.route_api_method = Some("openai-api".into());
    session.add_message(Role::User, text("do the long job"));
    session.save().unwrap();
    let mut agent = Agent::new_with_session(Arc::new(BoundSavedAccountProvider), Registry::empty(), session, None);
    let start = agent.message_count();

    // The phone polls status while the turn runs. Each read is a fresh facade
    // over the same originals and must leave the live turn's facade alone.
    for _ in 0..3 {
        let stub = Session::load_startup_stub(agent.session_id()).unwrap();
        assert_eq!(stub.id, agent.session.id);
        let _ = Session::load(agent.session_id()).unwrap();
    }

    // The ambient runner records that it created a resume turn for the approval.
    Session::append_resume_key(agent.session_id(), "req_live_turn").unwrap();

    // The turn writes its answer through the facade it began with.
    agent.add_message(Role::Assistant, text("RESULT approved"));
    agent
        .session
        .save()
        .expect("the live turn's own write must not be refused");

    assert_eq!(
        agent.latest_assistant_text_after(start).as_deref(),
        Some("RESULT approved"),
        "the answer the model produced must survive the marker and the status reads"
    );
    let persisted = Session::load(agent.session_id()).unwrap();
    assert_eq!(
        persisted.history_messages().unwrap().last().unwrap().content_preview(),
        "RESULT approved"
    );
    assert!(
        Session::journal_has_resume_key(agent.session_id(), "req_live_turn").unwrap(),
        "the runner's record must survive the turn's write"
    );

    match previous {
        Some(home) => crate::env::set_var("HORON_HOME", home),
        None => crate::env::remove_var("HORON_HOME"),
    }
    crate::config::Config::invalidate_cache();
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn memory_choice_persists_on_empty_session_and_under_disabled_global_feature() {
    use crate::config::MemoryBackendKind::{Local, Off, Wiki};

    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _restore = Restore(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", home.path());

    // 1. `/memory off` before the first message persists and survives restart.
    std::fs::write(home.path().join("config.toml"), "[memory]\nbackend = \"wiki\"\n").unwrap();
    crate::config::Config::invalidate_cache();
    let mut empty = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    let empty_id = empty.session_id().to_string();
    empty.handle_memory_command(&["off".to_string()]).await.unwrap();
    assert_eq!(empty.effective_memory_backend(), Off);
    drop(empty);
    let reloaded = Session::load(&empty_id).expect("empty session with /memory off must persist");
    let restarted = Agent::new_with_session(Arc::new(BoundSavedAccountProvider), Registry::empty(), reloaded, None);
    assert_eq!(restarted.effective_memory_backend(), Off);
    assert!(!restarted.memory_enabled());
    drop(restarted);

    // 2. Under `[features] memory = false`, `/memory on` and `/memory backend local`
    // both survive restart and cold `restore_session`.
    for cfg in [
        "[features]\nmemory = false\n[memory]\nbackend = \"wiki\"\n",
        "[features]\nmemory = false\n",
    ] {
        std::fs::write(home.path().join("config.toml"), cfg).unwrap();
        crate::config::Config::invalidate_cache();
        let mut agent = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
        let id = agent.session_id().to_string();
        agent.handle_memory_command(&["on".to_string()]).await.unwrap();
        assert_eq!(agent.effective_memory_backend(), Wiki, "live /memory on ({cfg})");
        drop(agent);

        let stored = Session::load(&id).unwrap();
        let restarted = Agent::new_with_session(Arc::new(BoundSavedAccountProvider), Registry::empty(), stored, None);
        assert_eq!(restarted.effective_memory_backend(), Wiki, "restart /memory on ({cfg})");
        drop(restarted);

        let mut client = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
        client.restore_session(&id).unwrap();
        assert_eq!(client.effective_memory_backend(), Wiki, "restore /memory on ({cfg})");

        client
            .handle_memory_command(&["backend".to_string(), "local".to_string()])
            .await
            .unwrap();
        assert_eq!(client.effective_memory_backend(), Local);
        drop(client);

        let stored = Session::load(&id).unwrap();
        let restarted = Agent::new_with_session(Arc::new(BoundSavedAccountProvider), Registry::empty(), stored, None);
        assert_eq!(
            restarted.effective_memory_backend(),
            Local,
            "restart /memory backend local"
        );
    }
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn restore_session_resyncs_memory_enabled_without_cross_session_leak_and_registers_pluggable_tools() {
    use crate::config::MemoryBackendKind::{Mnemopi, Off, Wiki};

    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _restore = Restore(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", home.path());
    std::fs::write(home.path().join("config.toml"), "[memory]\nbackend = \"wiki\"\n").unwrap();
    crate::config::Config::invalidate_cache();

    // Prepare normal Session B (Wiki) and pluggable Session C (Mnemopi).
    let mut session_b = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    session_b.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "session B".to_string(),
            cache_control: None,
        }],
    );
    let id_b = session_b.session_id().to_string();
    session_b.save_session().unwrap();
    drop(session_b);

    let mut session_c = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    let id_c = session_c.session_id().to_string();
    session_c
        .handle_memory_command(&["backend".to_string(), "mnemopi".to_string()])
        .await
        .unwrap();
    drop(session_c);

    // On a single reused Agent, turn memory off in Session A, then restore Session B:
    // Session B must NOT inherit Session A's disabled `memory_enabled` or gain an off range.
    let mut reused = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    reused.handle_memory_command(&["off".to_string()]).await.unwrap();
    assert!(!reused.memory_enabled());
    reused.restore_session(&id_b).unwrap();
    assert!(reused.memory_enabled(), "restoring Session B must reset memory_enabled");
    assert_eq!(reused.effective_memory_backend(), Wiki);
    assert!(
        reused.session.memory_off_ranges.is_empty(),
        "restoring Session B must not poison it with an open memory_off_ranges span"
    );

    // Restoring Session C and calling `sync_memory_backend_tools()` registers Mnemopi tools
    // onto a registry that started on the global `wiki` backend.
    reused.restore_session(&id_c).unwrap();
    reused.sync_memory_backend_tools().await;
    assert_eq!(reused.effective_memory_backend(), Mnemopi);
    let tools = reused.registry.tool_names().await;
    assert!(
        tools.iter().any(|name| name == "recall") && tools.iter().any(|name| name == "retain"),
        "cold restore of a pluggable backend session must register its tools in Registry: {tools:?}"
    );

    // Reverse leak check: under `[features] memory = false`, Session A turns memory ON,
    // then restoring default Session D (no memory choice) must reset back to Off.
    std::fs::write(home.path().join("config.toml"), "[features]\nmemory = false\n").unwrap();
    crate::config::Config::invalidate_cache();
    let mut session_d = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    session_d.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "session D".to_string(),
            cache_control: None,
        }],
    );
    let id_d = session_d.session_id().to_string();
    session_d.save_session().unwrap();
    drop(session_d);

    let mut reused2 = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    reused2.handle_memory_command(&["on".to_string()]).await.unwrap();
    assert!(reused2.memory_enabled());
    reused2.restore_session(&id_d).unwrap();
    assert!(!reused2.memory_enabled(), "restoring Session D must not inherit ON");
    assert_eq!(reused2.effective_memory_backend(), Off);
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn managed_memory_lock_and_forked_consult_child_respect_memory_choice() {
    use crate::config::{
        Config, Managed,
        MemoryBackendKind::{Local, Off},
    };
    use std::path::PathBuf;

    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _restore = Restore(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", home.path());
    std::fs::write(home.path().join("config.toml"), "[memory]\nbackend = \"wiki\"\n").unwrap();
    crate::config::Config::invalidate_cache();

    // Managed lock: `features.memory = false` rejects non-off backend choices and strips stored ones.
    let mut cfg_off = Config::default();
    cfg_off.features.memory = false;
    let fix_features = |key: &str| (key == "features.memory").then(|| PathBuf::from("/etc/horon/managed.toml"));
    let managed_off = Managed {
        config: &cfg_off,
        file: &fix_features,
    };
    assert!(
        super::memory_runtime::keep_managed_backend_with(&managed_off, Local).is_err(),
        "locked features.memory = false must reject /memory backend local"
    );
    let mut stored = Session::create(None, None);
    stored.memory_backend = Some(Local);
    super::memory_runtime::keep_allowed_choice_with(&mut stored, &managed_off);
    assert_eq!(stored.memory_backend, None);

    // Managed lock: `features.memory = true` rejects `Off` backend and strips stored `Some(Off)` + `memory_off`.
    let mut cfg_on = Config::default();
    cfg_on.features.memory = true;
    let managed_on = Managed {
        config: &cfg_on,
        file: &fix_features,
    };
    assert!(
        super::memory_runtime::keep_managed_backend_with(&managed_on, Off).is_err(),
        "locked features.memory = true must reject /memory backend off"
    );
    stored.memory_off = true;
    stored.memory_backend = Some(Off);
    super::memory_runtime::keep_allowed_choice_with(&mut stored, &managed_on);
    assert!(!stored.memory_off);
    assert_eq!(stored.memory_backend, None);

    // Consult child receiving a forked transcript from a `/memory off` parent keeps memory off.
    let mut parent = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    parent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "private conversation".to_string(),
            cache_control: None,
        }],
    );
    parent.handle_memory_command(&["off".to_string()]).await.unwrap();
    let mut consult_child = Agent::new(Arc::new(BoundSavedAccountProvider), Registry::empty());
    consult_child.install_forked_transcript(&parent.session).unwrap();
    assert!(!consult_child.memory_enabled());
    assert_eq!(consult_child.effective_memory_backend(), Off);
}

#[derive(Default)]
struct TierTrackingProvider {
    tier: std::sync::Mutex<Option<String>>,
}

#[async_trait]
impl Provider for TierTrackingProvider {
    async fn complete(&self, _: &[Message], _: &[ToolDefinition], _: &str, _: Option<&str>) -> Result<EventStream> {
        panic!("session metadata test must not send a request")
    }
    fn name(&self) -> &str {
        "OpenAI"
    }
    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self {
            tier: std::sync::Mutex::new(self.tier.lock().unwrap().clone()),
        })
    }
    fn service_tier(&self) -> Option<String> {
        self.tier
            .lock()
            .unwrap()
            .as_deref()
            .filter(|tier| *tier != "off")
            .map(str::to_owned)
    }
    fn set_service_tier(&self, tier: &str) -> Result<()> {
        *self.tier.lock().unwrap() = Some(tier.to_owned());
        Ok(())
    }
    fn clear_service_tier(&self) {
        *self.tier.lock().unwrap() = None;
    }
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn service_tier_and_advisor_choices_stay_isolated_rewind_fork_and_rollback() {
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    let _restore = Restore(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", home.path());
    crate::config::Config::invalidate_cache();

    let text = |s: &str| {
        vec![ContentBlock::Text {
            text: s.to_string(),
            cache_control: None,
        }]
    };

    // 1. 0-message persistence for `/fast` and `/advisor`.
    let mut session_a = Agent::new(Arc::new(TierTrackingProvider::default()), Registry::empty());
    let id_a = session_a.session_id().to_string();
    session_a.set_service_tier("priority").unwrap();
    session_a.choose_advisor(true).unwrap();
    assert_eq!(session_a.provider_handle().service_tier().as_deref(), Some("priority"));
    assert_eq!(session_a.advisor_enabled(), Some(true));
    drop(session_a);

    let stored_a = Session::load(&id_a).unwrap();
    assert_eq!(stored_a.service_tier.as_deref(), Some("priority"));
    assert_eq!(stored_a.advisor, Some(true));
    let reopened_a = Agent::new_with_session(
        Arc::new(TierTrackingProvider::default()),
        Registry::empty(),
        stored_a,
        None,
    );
    assert_eq!(reopened_a.provider_handle().service_tier().as_deref(), Some("priority"));
    assert_eq!(reopened_a.advisor_enabled(), Some(true));
    drop(reopened_a);

    // 2. Cross-session isolation on one reused Agent (no service_tier or advisor leak).
    let mut session_b = Agent::new(Arc::new(TierTrackingProvider::default()), Registry::empty());
    let id_b = session_b.session_id().to_string();
    session_b.add_message(Role::User, text("clean session"));
    session_b.save_session().unwrap();
    drop(session_b);

    let mut reused = Agent::new(Arc::new(TierTrackingProvider::default()), Registry::empty());
    reused.restore_session(&id_a).unwrap();
    assert_eq!(reused.provider_handle().service_tier().as_deref(), Some("priority"));
    assert_eq!(reused.advisor_enabled(), Some(true));
    // Even an ephemeral `--advisor` override on the old session must not bleed into Session B.
    reused.set_advisor_enabled(true);
    reused.restore_session(&id_b).unwrap();
    assert_eq!(
        reused.provider_handle().service_tier(),
        None,
        "switching to a session without a tier must clear the previous session's tier"
    );
    assert_eq!(
        reused.advisor_enabled(),
        None,
        "switching to a session without an advisor choice must not inherit the previous session's choice"
    );
    reused.restore_session(&id_a).unwrap();
    assert_eq!(reused.provider_handle().service_tier().as_deref(), Some("priority"));
    assert_eq!(reused.advisor_enabled(), Some(true));
    drop(reused);

    // 3. `/rewind` and `undo_rewind` resync both `service_tier` and `advisor`.
    let mut rw = Agent::new(Arc::new(TierTrackingProvider::default()), Registry::empty());
    let rw_id = rw.session_id().to_string();
    rw.add_message(Role::User, text("first"));
    rw.add_message(Role::Assistant, text("answer one"));
    rw.save_session().unwrap();
    rw.set_service_tier("priority").unwrap();
    rw.choose_advisor(true).unwrap();
    rw.add_message(Role::User, text("second"));
    rw.add_message(Role::Assistant, text("answer two"));
    rw.save_session().unwrap();
    assert_eq!(rw.provider_handle().service_tier().as_deref(), Some("priority"));
    assert_eq!(rw.advisor_enabled(), Some(true));

    rw.rewind_to_message(1).unwrap();
    assert_eq!(rw.session.service_tier, None);
    assert_eq!(rw.provider_handle().service_tier(), None);
    assert_eq!(rw.session.advisor, None);
    assert_eq!(rw.advisor_enabled(), None);

    rw.undo_rewind().unwrap();
    assert_eq!(rw.session.service_tier.as_deref(), Some("priority"));
    assert_eq!(rw.provider_handle().service_tier().as_deref(), Some("priority"));
    assert_eq!(rw.session.advisor, Some(true));
    assert_eq!(rw.advisor_enabled(), Some(true));

    // 4. Consult fork (`install_forked_transcript`) inherits `service_tier` and `advisor`.
    let mut consult_child = Agent::new(Arc::new(TierTrackingProvider::default()), Registry::empty());
    consult_child.install_forked_transcript(&rw.session).unwrap();
    assert_eq!(consult_child.session.service_tier.as_deref(), Some("priority"));
    assert_eq!(
        consult_child.provider_handle().service_tier().as_deref(),
        Some("priority")
    );
    assert_eq!(consult_child.session.advisor, Some(true));
    assert_eq!(consult_child.advisor_enabled(), Some(true));

    // 5. Save failure rolls back both in-memory session fields and live provider state.
    let mut conflicting = Session::load(&rw_id).unwrap();
    conflicting.add_message(Role::User, text("concurrent writer"));
    conflicting.save().unwrap();
    assert!(rw.set_service_tier("off").is_err());
    assert_eq!(rw.session.service_tier.as_deref(), Some("priority"));
    assert_eq!(rw.provider_handle().service_tier().as_deref(), Some("priority"));
    assert!(rw.choose_advisor(false).is_err());
    assert_eq!(rw.session.advisor, Some(true));
    assert_eq!(rw.advisor_enabled(), Some(true));
}
