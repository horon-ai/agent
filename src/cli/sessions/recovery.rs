//! `session recovery`: a read-only preview of what restoring one session would
//! touch.
//!
//! The preview reads the stored originals and nothing else. It never starts a
//! daemon, never opens a runtime journal and never writes, so it is safe to run
//! on a session another process is using. Resuming stays with the existing
//! `--resume` entry point; this command only says which work is eligible for it
//! and which work must wait for a human.
//!
//! One session, and the child sessions it owns (`metadata.parent_id`), fall into
//! one of four states:
//!
//! - `empty`: no messages, nothing to restore.
//! - `complete`: the last message is the assistant's and no tool call is open.
//! - `awaiting_reply`: the last message is the user's (or a tool result), so the
//!   turn stopped before the model answered. Nothing was started that the
//!   transcript does not show, so resuming it is eligible.
//! - `unresolved_tool_calls`: an assistant tool call has no result. Whether it
//!   ran is unknown and it may have side effects, so it is parked: never offered
//!   for an automatic resume, named for a decision.
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::Path;

use crate::message::{ContentBlock, Role};
use crate::session::event_store_api as store;

/// Upper bound on stored sessions read while looking for children.
const CHILD_SCAN_LIMIT: usize = 5000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RecoveryState {
    Empty,
    Complete,
    AwaitingReply,
    UnresolvedToolCalls(Vec<(String, String)>),
}

impl RecoveryState {
    fn name(&self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Complete => "complete",
            Self::AwaitingReply => "awaiting_reply",
            Self::UnresolvedToolCalls(_) => "unresolved_tool_calls",
        }
    }

    fn eligible(&self) -> bool {
        matches!(self, Self::AwaitingReply)
    }

    fn parked(&self) -> &[(String, String)] {
        match self {
            Self::UnresolvedToolCalls(calls) => calls,
            _ => &[],
        }
    }
}

/// Classify a transcript. Each item is one message's role and content blocks, in
/// order. Tool results count wherever they appear, so a call answered in a later
/// message is resolved.
pub(super) fn classify<'a>(messages: impl Iterator<Item = (&'a Role, &'a [ContentBlock])>) -> RecoveryState {
    let mut calls: Vec<(String, String)> = Vec::new();
    let mut answered: HashSet<String> = HashSet::new();
    let mut last_is_user = None;
    for (role, content) in messages {
        last_is_user = Some(matches!(role, Role::User));
        for block in content {
            match block {
                ContentBlock::ToolUse { id, name, .. } => calls.push((id.clone(), name.clone())),
                ContentBlock::ToolResult { tool_use_id, .. } => {
                    answered.insert(tool_use_id.clone());
                }
                _ => {}
            }
        }
    }
    let unresolved: Vec<(String, String)> = calls.into_iter().filter(|(id, _)| !answered.contains(id)).collect();
    match last_is_user {
        None => RecoveryState::Empty,
        Some(_) if !unresolved.is_empty() => RecoveryState::UnresolvedToolCalls(unresolved),
        Some(true) => RecoveryState::AwaitingReply,
        Some(false) => RecoveryState::Complete,
    }
}

struct Read {
    parent_id: Option<String>,
    title: Option<String>,
    state: RecoveryState,
    torn_tail_bytes: usize,
}

fn read_session(paths: &store::SessionPaths, id: &store::SessionId) -> Result<Read> {
    // A crash can leave half a record at the end of the log. Resuming drops it,
    // so the preview reads the complete records before it.
    let scan = store::full_scan(paths, id)?;
    let graph = store::EventGraph::from_log(paths, id, &scan)?;
    let view = store::selection::replay(paths, id, &graph)?;
    let state = classify(
        view.messages()
            .iter()
            .map(|row| (&row.message.role, row.message.content.as_slice())),
    );
    let metadata = view.metadata();
    Ok(Read {
        parent_id: metadata.parent_id.clone(),
        title: metadata.custom_title.clone().or_else(|| metadata.title.clone()),
        state,
        torn_tail_bytes: scan.torn_tail.len(),
    })
}

fn state_json(session_id: &str, title: Option<&str>, state: &RecoveryState) -> Value {
    let parked: Vec<Value> = state
        .parked()
        .iter()
        .map(|(id, name)| json!({"tool_call_id": id, "tool": name}))
        .collect();
    json!({
        "session_id": session_id,
        "title": title,
        "state": state.name(),
        "eligible": state.eligible(),
        "parked_tool_calls": parked,
    })
}

/// Build the preview for `id` and the children it owns.
pub(super) fn build_report(paths: &store::SessionPaths, id: &store::SessionId) -> Result<Value> {
    let Some(layout) = store::reader::layout(paths, id)? else {
        bail!(
            "session {} has no original under {}",
            id.as_str(),
            paths.root().display()
        );
    };
    if layout != store::reader::SourceLayout::Canonical {
        bail!(
            "session {} is not in the current layout; run `session migrate` before previewing its recovery",
            id.as_str()
        );
    }
    let target = read_session(paths, id).with_context(|| format!("could not read session {}", id.as_str()))?;

    let mut children = Vec::new();
    let mut unreadable = Vec::new();
    let mut scanned = 0usize;
    let mut truncated = false;
    let mut scanner = store::reader::ParentScanner::new();
    for source in store::reader::sources(paths)? {
        if source.layout != store::reader::SourceLayout::Canonical || source.session_id == *id {
            continue;
        }
        if scanned >= CHILD_SCAN_LIMIT {
            truncated = true;
            break;
        }
        scanned += 1;
        let record_result = match scanner.scan_canonical_parent(paths, &source.session_id) {
            Ok(store::reader::CanonicalParent::Known(parent)) => {
                if parent.as_deref() != Some(id.as_str()) {
                    continue;
                }
                read_session(paths, &source.session_id)
            }
            Ok(store::reader::CanonicalParent::NeedsReplay) => read_session(paths, &source.session_id),
            Err(error) => {
                unreadable.push(json!({"session_id": source.session_id.as_str(), "error": error.to_string()}));
                continue;
            }
        };
        match record_result {
            Ok(read) if read.parent_id.as_deref() == Some(id.as_str()) => {
                children.push(state_json(
                    source.session_id.as_str(),
                    read.title.as_deref(),
                    &read.state,
                ));
            }
            Ok(_) => {}
            Err(error) => {
                unreadable.push(json!({"session_id": source.session_id.as_str(), "error": error.to_string()}))
            }
        }
    }
    children.sort_by(|a, b| a["session_id"].as_str().cmp(&b["session_id"].as_str()));

    let mut report = state_json(id.as_str(), target.title.as_deref(), &target.state);
    let count = |key: &str, want: bool| children.iter().filter(|child| child[key] == json!(want)).count();
    let parked_children = children
        .iter()
        .filter(|child| {
            child["parked_tool_calls"]
                .as_array()
                .is_some_and(|calls| !calls.is_empty())
        })
        .count();
    let eligible_children = count("eligible", true);
    let child_count = children.len();
    report["torn_tail_bytes"] = json!(target.torn_tail_bytes);
    report["children"] = Value::Array(children);
    report["unreadable_sessions"] = json!(unreadable);
    report["child_scan_truncated"] = json!(truncated);
    report["summary"] = json!({
        "eligible_sessions": eligible_children + usize::from(target.state.eligible()),
        "parked_sessions": parked_children + usize::from(!target.state.parked().is_empty()),
        "children": child_count,
    });
    report["resume_command"] = json!(format!("horon-agent --resume {}", id.as_str()));
    Ok(report)
}

pub(super) fn format_doctor_row(row: &Value) -> String {
    let session_id = row["session_id"].as_str().unwrap_or("");
    let layout = row["layout"].as_str().unwrap_or("");
    let summary = if let Some(events) = row.get("events").and_then(Value::as_u64) {
        format!("events={events}")
    } else if let Some(messages) = row.get("messages").and_then(Value::as_u64) {
        format!("messages={messages}")
    } else if row["migration_required"] == json!(true) {
        "migration_required=true".to_owned()
    } else {
        "events=0".to_owned()
    };
    match row
        .get("torn_tail_bytes")
        .and_then(Value::as_u64)
        .filter(|&bytes| bytes > 0)
    {
        Some(torn) => format!(
            "{session_id} [{layout}] {summary} torn_tail_bytes={torn} damage={}",
            row["damage"]
        ),
        None => format!("{session_id} [{layout}] {summary} damage={}", row["damage"]),
    }
}

pub(super) fn run(home: &Path, session: &str, json_output: bool) -> Result<()> {
    let id = super::parse_id(session)?;
    let report = build_report(&super::store_paths(home), &id)?;
    if json_output {
        return super::emit(true, &report);
    }
    print_report(&report);
    Ok(())
}

fn print_report(report: &Value) {
    let line = |item: &Value| {
        let title = match item["title"].as_str() {
            Some(title) => format!(" ({title})"),
            None => String::new(),
        };
        format!(
            "{}{}: {}{}",
            item["session_id"].as_str().unwrap_or(""),
            title,
            item["state"].as_str().unwrap_or(""),
            if item["eligible"] == json!(true) {
                ", eligible to resume"
            } else {
                ""
            }
        )
    };
    println!("session {}", line(report));
    let parked = |item: &Value| {
        for call in item["parked_tool_calls"].as_array().into_iter().flatten() {
            println!(
                "  parked: tool call {} ({}) has no result and may have side effects; decide before resuming",
                call["tool_call_id"].as_str().unwrap_or(""),
                call["tool"].as_str().unwrap_or("")
            );
        }
    };
    parked(report);
    if report["torn_tail_bytes"] != json!(0) {
        println!(
            "note: the log ends in an incomplete record of {} bytes, left by an interrupted write; resuming removes it",
            report["torn_tail_bytes"]
        );
    }
    let children: &[Value] = report["children"].as_array().map_or(&[], Vec::as_slice);
    if children.is_empty() {
        println!("children: none");
    } else {
        println!("children:");
        for child in children {
            println!("  {}", line(child));
            parked(child);
        }
    }
    if report["child_scan_truncated"] == json!(true) {
        println!("note: child scan stopped after {CHILD_SCAN_LIMIT} stored sessions");
    }
    println!(
        "eligible: {}, parked: {}",
        report["summary"]["eligible_sessions"], report["summary"]["parked_sessions"]
    );
    println!(
        "This preview changed nothing. To resume: {}",
        report["resume_command"].as_str().unwrap_or("")
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> ContentBlock {
        ContentBlock::Text {
            text: text.to_owned(),
            cache_control: None,
        }
    }

    fn call(id: &str, name: &str) -> ContentBlock {
        ContentBlock::ToolUse {
            id: id.to_owned(),
            name: name.to_owned(),
            input: json!({}),
            thought_signature: None,
        }
    }

    struct Home {
        previous: Option<std::ffi::OsString>,
        _dir: tempfile::TempDir,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl Home {
        fn new() -> Self {
            let lock = crate::storage::lock_test_env();
            let dir = tempfile::tempdir().expect("temp home");
            let previous = std::env::var_os("HORON_HOME");
            crate::env::set_var("HORON_HOME", dir.path());
            crate::config::Config::invalidate_cache();
            Self {
                previous,
                _dir: dir,
                _lock: lock,
            }
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            match self.previous.take() {
                Some(previous) => crate::env::set_var("HORON_HOME", previous),
                None => crate::env::remove_var("HORON_HOME"),
            }
            crate::config::Config::invalidate_cache();
        }
    }

    fn store_session(id: &str, parent: Option<&str>, rows: Vec<(Role, Vec<ContentBlock>)>) -> Result<()> {
        let mut session = crate::session::Session::create_with_id(id.to_owned(), parent.map(str::to_owned), None);
        for (role, content) in rows {
            session.add_message(role, content);
        }
        session.save()?;
        Ok(())
    }

    fn snapshot(root: &Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("read dir").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    files.insert(path.clone(), std::fs::read(&path).expect("read file"));
                }
            }
        }
        files
    }

    #[test]
    fn a_session_command_takes_the_short_name_and_refuses_an_unknown_one() -> Result<()> {
        let _home = Home::new();
        let id = "session_fox_1767225600000_0123456789abcdef";
        store_session(id, None, vec![(Role::User, vec![text("plan")])])?;
        let archive = |session: &str| {
            crate::cli::sessions::run_session_command(crate::cli::args::SessionCommand::Archive {
                session: session.to_owned(),
                json: false,
            })
        };
        archive("fox")?;
        assert!(
            crate::cli::sessions::saved_sessions(&super::super::store_paths(&super::super::home()?), false)?[0]
                .archived
        );
        let unknown = archive("wolf").expect_err("there is no such session");
        assert!(
            unknown.to_string().contains("No session found matching 'wolf'"),
            "{unknown}"
        );
        Ok(())
    }

    #[test]
    fn readonly_commands_resolve_damaged_short_names_without_writing_and_refuse_ambiguity() -> Result<()> {
        let home = Home::new();
        let damaged = "session_fox_1767225600000_0123456789abcdef";
        store_session(damaged, None, vec![(Role::User, vec![text("plan")])])?;

        let store_root = home._dir.path().canonicalize()?;
        let paths = super::super::store_paths(&store_root);
        let damaged_id = store::SessionId::parse(damaged).map_err(|error| anyhow::anyhow!("{}", error.message))?;
        let log = paths.events_log(&damaged_id)?;
        std::fs::write(&log, [std::fs::read(&log)?.as_slice(), b"{\"half"].concat())?;

        let before = snapshot(&store_root);
        crate::cli::sessions::run_session_command(crate::cli::args::SessionCommand::Recovery {
            session: "fox".to_owned(),
            json: true,
        })?;
        crate::cli::sessions::run_session_command(crate::cli::args::SessionCommand::Doctor {
            session: Some("fox".to_owned()),
            json: true,
        })?;
        crate::cli::sessions::run_session_command(crate::cli::args::SessionCommand::Inspect {
            session: "fox".to_owned(),
            json: true,
        })?;
        let after = snapshot(&store_root);
        assert_eq!(before, after, "read-only short-name lookup must not touch the store");

        // Adding a second healthy session with the same short name must make
        // short-name lookup ambiguous instead of silently picking only the healthy one.
        let healthy = "session_fox_1767225601000_fedcba9876543210";
        store_session(healthy, None, vec![(Role::User, vec![text("other")])])?;
        for err in [
            crate::session::require_one_session_readonly("fox").expect_err("ambiguous readonly"),
            crate::session::require_one_session("fox").expect_err("ambiguous mutable"),
        ] {
            let msg = err.to_string();
            assert!(msg.contains(damaged) && msg.contains(healthy), "{msg}");
        }
        Ok(())
    }

    #[test]
    fn the_preview_offers_only_interrupted_children_parks_tool_calls_and_changes_nothing() -> Result<()> {
        let home = Home::new();
        let root = "session_recovery_parent";
        store_session(
            root,
            None,
            vec![(Role::User, vec![text("plan")]), (Role::Assistant, vec![text("ok")])],
        )?;
        store_session(
            "session_recovery_waiting",
            Some(root),
            vec![(Role::User, vec![text("go")])],
        )?;
        store_session(
            "session_recovery_done",
            Some(root),
            vec![(Role::User, vec![text("go")]), (Role::Assistant, vec![text("done")])],
        )?;
        store_session(
            "session_recovery_parked",
            Some(root),
            vec![
                (Role::User, vec![text("go")]),
                (Role::Assistant, vec![call("c9", "bash")]),
            ],
        )?;
        store_session(
            "session_recovery_stranger",
            None,
            vec![(Role::User, vec![text("unrelated")])],
        )?;

        let store_root = home._dir.path().canonicalize()?;
        let paths = super::super::store_paths(&store_root);
        let id = store::SessionId::parse(root).map_err(|error| anyhow::anyhow!("{}", error.message))?;
        // A crash while the next record was written.
        let log = paths.events_log(&id)?;
        std::fs::write(&log, [std::fs::read(&log)?.as_slice(), b"{\"half"].concat())?;
        let before = snapshot(&store_root);
        let report = build_report(&paths, &id)?;
        let after = snapshot(&store_root);
        assert_eq!(before, after, "the preview must not write anything");

        assert_eq!(report["state"], "complete");
        assert_eq!(report["torn_tail_bytes"], 6);
        let children = report["children"].as_array().expect("children");
        let by_id = |id: &str| {
            children
                .iter()
                .find(|child| child["session_id"] == id)
                .expect("child present")
        };
        assert_eq!(children.len(), 3, "the unrelated session is not a child");
        assert_eq!(by_id("session_recovery_waiting")["eligible"], true);
        assert_eq!(by_id("session_recovery_done")["eligible"], false);
        let parked = by_id("session_recovery_parked");
        assert_eq!(parked["eligible"], false);
        assert_eq!(parked["parked_tool_calls"][0]["tool_call_id"], "c9");
        assert_eq!(report["summary"]["eligible_sessions"], 1);
        assert_eq!(report["summary"]["parked_sessions"], 1);
        Ok(())
    }

    #[test]
    fn doctor_row_reports_torn_tail_and_snapshot_counts() {
        assert_eq!(
            format_doctor_row(&json!({
                "session_id": "ses_clean",
                "layout": "canonical",
                "events": 4,
                "torn_tail_bytes": 0,
                "damage": Value::Null,
            })),
            "ses_clean [canonical] events=4 damage=null"
        );
        assert_eq!(
            format_doctor_row(&json!({
                "session_id": "ses_torn",
                "layout": "canonical",
                "events": 4,
                "torn_tail_bytes": 17,
                "damage": Value::Null,
            })),
            "ses_torn [canonical] events=4 torn_tail_bytes=17 damage=null"
        );
        assert_eq!(
            format_doctor_row(&json!({
                "session_id": "ses_snapshot",
                "layout": "snapshot",
                "messages": 6,
                "damage": Value::Null,
            })),
            "ses_snapshot [snapshot] messages=6 damage=null"
        );
        assert_eq!(
            format_doctor_row(&json!({
                "session_id": "ses_migrate",
                "layout": "snapshot",
                "migration_required": true,
                "damage": Value::Null,
            })),
            "ses_migrate [snapshot] migration_required=true damage=null"
        );
    }
}
