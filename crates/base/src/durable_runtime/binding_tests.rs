//! Run rows carry the host-local session binding, and a checkpoint keeps the
//! newest one across compaction.
//!
//! These tests pin four properties the session layer will rely on: the newest
//! `rev` wins (with the later row winning a tie), the binding survives a
//! checkpoint rewrite, a row an older build wrote is byte-for-byte unchanged and
//! still parses, and a binding row whose flush fails leaves no state behind.

use super::*;
use std::path::Path;
use tempfile::TempDir;

fn temp_root() -> TempDir {
    TempDir::new().expect("temp dir")
}

fn journal_path(root: &Path, session: &str) -> std::path::PathBuf {
    root.join(session).join(JOURNAL_FILE_NAME)
}

/// Write a journal fixture directly, creating the session directory an open
/// would normally create.
fn seed(root: &Path, session: &str, bytes: &str) {
    let path = journal_path(root, session);
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("session dir");
    std::fs::write(&path, bytes).expect("seed the fixture");
}

/// The journal bytes this build wrote before run rows carried a binding, copied
/// from a real journal. They may not change: an older binary has to read these
/// rows, and a new binary has to leave them byte-for-byte as they were.
const PRE_BINDING_JOURNAL: &str = concat!(
    r#"{"v":1,"seq":1,"session_id":"ses_fixture","kind":"checkpoint","id":"24e284eb-c5ec-4c61-8e07-fab4e0708f72","at":"2026-11-07T13:35:09.211453Z","payload":{"generation":1,"last_seq":0,"start_seq":1,"state":{"controls":{},"input_receipts":{},"inputs":{},"monitors":{},"runs":{},"wakes":{}}}}"#,
    "\n",
    r#"{"v":1,"seq":2,"session_id":"ses_fixture","kind":"run.started","id":"5b976ee6-ed66-4e8c-8271-a80891e034ab","at":"2026-11-07T13:35:09.211532Z","payload":{}}"#,
    "\n",
    r#"{"v":1,"seq":3,"session_id":"ses_fixture","kind":"run.stopped","id":"5b976ee6-ed66-4e8c-8271-a80891e034ab","at":"2026-11-07T13:35:09.546835Z","payload":{"cause":"completed"}}"#,
    "\n",
    r#"{"v":1,"seq":4,"session_id":"ses_fixture","kind":"run.started","id":"d5fb0680-ceb9-46b4-99ec-1c63065101c6","at":"2026-11-07T13:35:29.608221Z","payload":{"input_id":"5e1f0b0a-8b3b-4a1a-9a5e-1b2c3d4e5f60"}}"#,
    "\n",
    r#"{"v":1,"seq":5,"session_id":"ses_fixture","kind":"run.stopped","id":"d5fb0680-ceb9-46b4-99ec-1c63065101c6","at":"2026-11-07T13:35:31.194002Z","payload":{"cause":"completed","input_id":"5e1f0b0a-8b3b-4a1a-9a5e-1b2c3d4e5f60"}}"#,
    "\n"
);

#[test]
fn the_pre_binding_format_replays_and_reserializes_to_the_same_bytes() {
    let temp = temp_root();
    let session = "ses_fixture";
    seed(temp.path(), session, PRE_BINDING_JOURNAL);

    let mut store = DurableRuntimeStore::open_in(temp.path(), session).expect("a pre-change journal loads");
    assert_eq!(store.last_seq(), 5);
    assert_eq!(store.state().runs.len(), 2, "both fixture runs replay");
    assert!(
        store.state().runs.values().all(|run| run.stop.is_some()),
        "both fixture runs are closed"
    );
    assert_eq!(
        store.latest_binding().expect("lookup"),
        None,
        "the fixture carries no binding, and none is invented"
    );
    drop(store);

    // Every row must reserialize to the exact bytes it was read from: a field
    // that is `None` is skipped, not written as `null`.
    for line in PRE_BINDING_JOURNAL.lines() {
        let record = JournalRecord::from_line(line.as_bytes()).expect("fixture row parses");
        let rewritten = record.to_line().expect("fixture row reserializes");
        assert_eq!(
            rewritten.trim_end_matches('\n'),
            line,
            "a binding-less row must serialize to the bytes it was read from"
        );
    }
}
