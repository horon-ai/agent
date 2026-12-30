use super::*;
use anyhow::{Result, anyhow};

/// A temporary directory together with its canonical spelling.
///
/// On macOS `TempDir::path()` is `/var/folders/...`, `/var` is a symlink to
/// `private/var`, and `getcwd` (which a session records as its working
/// directory) always reports the canonical path. Bind the fixture to the
/// canonical spelling so it compares against what the product records. The
/// returned `TempDir` has to outlive the path it hands back.
pub(in crate::session) fn canonical_tempdir(prefix: &str) -> Result<(tempfile::TempDir, std::path::PathBuf)> {
    let dir = tempfile::Builder::new()
        .prefix(prefix)
        .tempdir()
        .map_err(|e| anyhow!(e))?;
    let path = dir.path().canonicalize().map_err(|e| anyhow!(e))?;
    Ok((dir, path))
}

#[test]
fn test_journal_replay_skips_corrupt_line_and_keeps_tail() -> Result<()> {
    let _env_lock = lock_env();
    let temp_home = tempfile::Builder::new()
        .prefix("horon-agent-session-journal-corrupt-test-")
        .tempdir()
        .map_err(|e| anyhow!(e))?;
    let _home = EnvVarGuard::set("HORON_HOME", temp_home.path().as_os_str());

    let session_id = "session_journal_corrupt_tail_test";
    let mut session = Session::create_with_id(session_id.to_string(), None, Some("corrupt journal test".to_string()));
    session.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "first".to_string(),
            cache_control: None,
        }],
    );
    save_legacy_fixture(&mut session)?;

    // Two good journal entries.
    session.add_message(
        Role::Assistant,
        vec![ContentBlock::Text {
            text: "second".to_string(),
            cache_control: None,
        }],
    );
    save_legacy_fixture(&mut session)?;
    session.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "third".to_string(),
            cache_control: None,
        }],
    );
    save_legacy_fixture(&mut session)?;

    // Corrupt the middle line (torn write) but keep the final line intact.
    let journal_path = session_journal_path(session_id)?;
    let journal = std::fs::read_to_string(&journal_path)?;
    let lines: Vec<&str> = journal.lines().collect();
    assert_eq!(lines.len(), 2);
    let torn = &lines[0][..lines[0].len() / 2];
    std::fs::write(&journal_path, format!("{}\n{}\n", torn, lines[1]))?;

    // The last prompt ("third") must survive even though an earlier journal
    // line is unparseable.
    let sources = legacy_source_bytes(session_id)?;
    let loaded = Session::load(session_id)?;
    assert_eq!(loaded.active_context().len(), 2);
    assert_eq!(loaded.active_context()[0].content_preview(), "first");
    assert_eq!(loaded.active_context()[1].content_preview(), "third");

    let remote = Session::load_for_remote_startup(session_id)?;
    assert_eq!(remote.active_context().len(), 2);
    assert_eq!(remote.active_context()[1].content_preview(), "third");
    assert_legacy_sources_unchanged(&sources)?;
    Ok(())
}

#[test]
fn test_redacted_for_export_redacts_tool_result_and_tool_input() -> Result<()> {
    let mut session = Session::create_with_id(
        "session_redact_persist_test".to_string(),
        None,
        Some("redaction test".to_string()),
    );

    session.add_message(
        Role::User,
        vec![ContentBlock::tool_result(
            "tool_1",
            "OPENROUTER_API_KEY=sk-or-v1-abcdefghijklmnopqrstuvwxyz0123456789",
            None,
        )],
    );

    session.add_message(
        Role::Assistant,
        vec![ContentBlock::ToolUse {
            id: "tool_2".to_string(),
            name: "bash".to_string(),
            input: serde_json::json!({
                "command": "echo ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123",
                "api_key": "short-secret-value",
                "source": "fn add(a: i32, b: i32) -> i32 { a + b }"
            }),
            thought_signature: None,
        }],
    );

    let persisted = session.redacted_for_export()?;

    let first_content = &persisted.active_context()[0].content[0];
    let ContentBlock::ToolResult { content, .. } = first_content else {
        return Err(anyhow!("expected tool result block"));
    };
    assert!(content.contains("OPENROUTER_API_KEY=[REDACTED_SECRET]"));
    assert!(!content.contains("sk-or-v1-abcdefghijklmnopqrstuvwxyz0123456789"));

    let second_content = &persisted.active_context()[1].content[0];
    let ContentBlock::ToolUse { input, .. } = second_content else {
        return Err(anyhow!("expected tool use block"));
    };
    let input_str = input.to_string();
    assert!(input_str.contains("[REDACTED_SECRET]"));
    assert!(!input_str.contains("ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123"));
    assert!(!input_str.contains("short-secret-value"));
    assert!(input_str.contains("fn add(a: i32, b: i32)"));
    Ok(())
}

/// The guard's effect has to be visible to the OS, not only to Rust: a real
/// `pmset -g assertions` read must show the sleep assertion the guard created.
///
/// `pmset` has no pid option and prints the whole machine's table, but each row
/// is prefixed with its owning process (`pid <pid>(<name>): ...`), so every read
/// below is scoped to this test process. The reason string itself is hardcoded
/// in `StreamingGuard::new` and cannot be made unique to this test, and the pid
/// scope alone cannot tell this test's own guards apart: two live assertions
/// from one process share pid and reason. Each row also carries that
/// assertion's bracketed id (`[0x...]`), which differs per assertion, so each
/// stage asserts on the ids that appeared or disappeared relative to the read
/// taken before it. Without that, a row left behind by stage 1 would satisfy
/// stage 3's registration check even if stage 3's guard never registered.
///
/// The release is asynchronous: `PowerAssertion::drop` calls
/// `IOPMAssertionRelease`, and powerd drops the row from its table some time
/// after that call returns. A single read taken immediately after the drop
/// asserts on a race; waiting for the row to disappear, bounded by a deadline,
/// asserts on the guarantee.
#[cfg(target_os = "macos")]
#[test]
fn streaming_guard_creates_visible_macos_sleep_assertion() {
    let _lock = lock_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let _home = EnvVarGuard::set("HORON_HOME", temp.path());

    let reason = "HoronAgent streaming model response";
    // Other tests in this binary share the process; whatever matching rows
    // already exist belong to none of the guards created below.
    let baseline = own_streaming_row_ids(&pmset_assertions(), reason);

    // 1. The guard holds a live assertion, and the OS lists that assertion
    //    under this process: exactly one row appears, and its id is remembered
    //    so stage 3 can prove it created a different assertion.
    let mut streaming = StreamingGuard::new("session_power");
    assert!(
        streaming.assertion_is_active(),
        "StreamingGuard must hold a macOS sleep-prevention assertion while streaming"
    );
    let stdout = pmset_assertions();
    let after_stage_one = own_streaming_row_ids(&stdout, reason);
    let stage_one_ids = ids_added_since(&baseline, &after_stage_one);
    assert_eq!(
        stage_one_ids.len(),
        1,
        "creating the guard must add exactly one row for this process; output was:\n{stdout}"
    );

    // 2. In-process truth: the release path `Drop` runs clears the assertion.
    //    A dropped value cannot be queried, so the release is driven through the
    //    same code while the value is still live. The later `drop` then exercises
    //    the real `Drop` path on an already-released assertion.
    streaming.release_sleep_assertion();
    assert!(
        !streaming.assertion_is_active(),
        "releasing the guard's assertion must clear the in-process state"
    );
    drop(streaming);

    //    OS truth for that explicit release: the id created in stage 1 has to
    //    leave the table. Waiting for that specific id rather than for any row
    //    also gives stage 3 a clean baseline.
    wait_for_own_streaming_ids(
        reason,
        "the explicitly released assertion must leave pmset's table within 5s",
        |ids| !ids.contains(&stage_one_ids[0]),
    );

    // 3. OS truth: a guard dropped without an explicit release removes its row
    //    from the machine table, bounded by a deadline. The row leaves powerd's
    //    table asynchronously after `IOPMAssertionRelease` returns, so a single
    //    immediate read would assert on a race rather than on the guarantee.
    let streaming = StreamingGuard::new("session_power");
    let stdout = pmset_assertions();
    let after_stage_three = own_streaming_row_ids(&stdout, reason);
    let stage_three_ids = ids_added_since(&after_stage_one, &after_stage_three);
    assert_eq!(
        stage_three_ids.len(),
        1,
        "the second guard must add its own row to the table; output was:\n{stdout}"
    );
    assert_ne!(
        stage_three_ids[0], stage_one_ids[0],
        "stage 3 must create a new assertion id, not observe stage 1's"
    );
    drop(streaming);

    wait_for_own_streaming_ids(
        reason,
        "the streaming assertion must be released within 5s of guard drop",
        |ids| !ids.contains(&stage_three_ids[0]),
    );
}

#[cfg(target_os = "macos")]
fn pmset_assertions() -> String {
    let output = std::process::Command::new("pmset")
        .args(["-g", "assertions"])
        .output()
        .expect("pmset -g assertions should run on macOS");
    assert!(output.status.success(), "pmset should succeed");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The bracketed assertion ids of this process's `pmset -g assertions` rows that
/// mention `needle`.
///
/// `pmset` has no pid filter option, so the owning pid is read off the row
/// prefix instead of matching the needle against the machine-global table. Each
/// row also prints `[0x...]`, which identifies that one assertion: its low 16
/// bits are the `IOPMAssertionID` that `IOPMAssertionCreateWithName` returned.
/// Verified on macOS by creating two assertions with one reason from one process
/// and reading both ids back: the returned ids `0x9d88`/`0x9d89` appeared as
/// `[0x...9d88]`/`[0x...9d89]`, so two live assertions from a single process are
/// distinguishable here.
#[cfg(target_os = "macos")]
fn own_streaming_row_ids(stdout: &str, needle: &str) -> Vec<String> {
    let own_prefix = format!("pid {}(", std::process::id());
    stdout
        .lines()
        .filter(|line| line.trim_start().starts_with(&own_prefix) && line.contains(needle))
        .filter_map(|line| {
            let open = line.find('[')?;
            let close = line[open..].find(']')? + open;
            Some(line[open + 1..close].to_string())
        })
        .collect()
}

/// The ids in `after` that were not in `before`. Comparing two reads of the same
/// process's table is what makes a stage's own assertion identifiable when the
/// process holds other assertions that match the same reason string.
#[cfg(target_os = "macos")]
fn ids_added_since(before: &[String], after: &[String]) -> Vec<String> {
    after.iter().filter(|id| !before.contains(id)).cloned().collect()
}

/// Poll `pmset` until `done` accepts this process's matching assertion ids,
/// bounded by 5s. Fails with `context` and the last table read if the deadline
/// passes first.
#[cfg(target_os = "macos")]
fn wait_for_own_streaming_ids<F>(reason: &str, context: &str, done: F)
where
    F: Fn(&[String]) -> bool,
{
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let stdout = pmset_assertions();
        if done(&own_streaming_row_ids(&stdout, reason)) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "{context}; output was:\n{stdout}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

// Produces the superseded format only as an explicit legacy input fixture.
fn save_legacy_fixture(session: &mut Session) -> Result<()> {
    use super::super::journal::{PersistVectorMode, SessionJournalEntry};
    session.updated_at = session.updated_at + horon_agent_time::Duration::seconds(1);
    let snapshot = session_path(&session.id)?;
    let journal = session_journal_path(&session.id)?;
    if !snapshot.exists() || session.event_state.persist_state.messages_mode == PersistVectorMode::Full {
        let mut old = session.history_snapshot()?;
        old.status = SessionStatus::Closed;
        old.last_pid = None;
        crate::storage::write_json(&snapshot, &old)?;
        if journal.exists() {
            std::fs::remove_file(journal)?;
        }
    } else {
        let mut meta = session.journal_meta();
        meta.status = SessionStatus::Closed;
        meta.last_pid = None;
        let entry = SessionJournalEntry {
            meta,
            append_messages: session.active_context()[session.event_state.persist_state.messages_len..].to_vec(),
            append_env_snapshots: Vec::new(),
            append_memory_injections: Vec::new(),
            append_replay_events: Vec::new(),
        };
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(journal)?;
        writeln!(file, "{}", serde_json::to_string(&entry)?)?;
        file.sync_all()?;
    }
    session.reset_persist_state(true);
    Ok(())
}

fn legacy_source_bytes(id: &str) -> Result<Vec<(std::path::PathBuf, Vec<u8>)>> {
    let snapshot = session_path(id)?;
    [
        snapshot.clone(),
        session_journal_path(id)?,
        snapshot.with_extension("bak"),
    ]
    .into_iter()
    .filter(|path| path.exists())
    .map(|path| Ok((path.clone(), std::fs::read(path)?)))
    .collect()
}
fn assert_legacy_sources_unchanged(sources: &[(std::path::PathBuf, Vec<u8>)]) -> Result<()> {
    for (path, original) in sources {
        assert_eq!(&std::fs::read(path)?, original);
    }
    Ok(())
}

/// Provider projection digest for the fixed fixture below, captured from the
/// tree before the projection cache landed and pinned here so any change to what the provider
/// receives (message order, content, image decay, stripping, budget) fails.
const PROVIDER_PROJECTION_BASELINE_DIGEST: &str = "53f3177785204cdd";

#[test]
fn provider_projection_digest_matches_the_pre_change_baseline() {
    let mut session = Session::create_with_id(
        "session_provider_projection_digest".to_string(),
        None,
        Some("Provider projection digest".to_string()),
    );
    for index in 0..(horon_agent_compaction_core::TOOL_IMAGE_DECAY_TRIGGER_COUNT + 4) {
        session.messages.push(StoredMessage {
            turn_start: false,
            id: format!("msg_{index}"),
            role: if index.is_multiple_of(2) {
                Role::User
            } else {
                Role::Assistant
            },
            content: vec![
                ContentBlock::Text {
                    text: format!("turn {index}"),
                    cache_control: None,
                },
                ContentBlock::ToolUse {
                    id: format!("call_{index}"),
                    name: "read".into(),
                    input: serde_json::json!({"path": "src/main.rs"}),
                    thought_signature: None,
                },
                ContentBlock::tool_result(
                    &format!("call_{index}"),
                    &format!("Captured main display #{index}"),
                    None,
                ),
                ContentBlock::Image {
                    media_type: "image/png".to_string(),
                    data: "A".repeat(4 * 1024),
                },
            ],
            timestamp: None,
            ..Default::default()
        });
        session.mark_messages_full_dirty();
    }

    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut feed = |bytes: &[u8]| {
        for byte in bytes {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    let decayed = serde_json::to_vec(session.provider_messages()).expect("decayed projection");
    feed(&decayed);
    let decayed_len = decayed.len();

    session.strip_all_images();
    let stripped = serde_json::to_vec(session.provider_messages()).expect("stripped projection");
    feed(&stripped);
    let stripped_len = stripped.len();

    session.strip_oversized_images(8 * 1024);
    let budgeted = serde_json::to_vec(session.provider_messages()).expect("budgeted projection");
    feed(&budgeted);
    let budgeted_len = budgeted.len();

    println!("QA_PROJECTION digest={hash:016x} decayed={decayed_len} stripped={stripped_len} budgeted={budgeted_len}");
    assert_eq!(
        format!("{hash:016x}"),
        PROVIDER_PROJECTION_BASELINE_DIGEST,
        "the provider must receive the same bytes as before the change"
    );
    assert_eq!((decayed_len, stripped_len, budgeted_len), (30795, 7035, 7035));
}
