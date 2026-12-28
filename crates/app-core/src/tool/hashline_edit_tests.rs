use super::{HashlineOp, HashlineOpKind};
use crate::tool::edit::EditTool;
use crate::tool::{Tool, ToolContext, ToolExecutionMode};
use horon_agent_edit_safety::tag_for;
use serde_json::{Value, json};
use std::path::Path;

fn context(dir: &Path, session: &str, call: &str) -> ToolContext {
    ToolContext {
        session_id: session.to_string(),
        message_id: "message".to_string(),
        tool_call_id: call.to_string(),
        working_dir: Some(dir.to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

fn anchor(content: &str, line: usize) -> String {
    let text = content
        .lines()
        .nth(line - 1)
        .unwrap_or_else(|| panic!("no line {line}"));
    format!("{line}#{}", tag_for(text.as_bytes()))
}

fn op(start: &str, end: Option<&str>, new_text: &str) -> HashlineOp {
    HashlineOp {
        start_anchor: start.to_string(),
        end_anchor: end.map(str::to_string),
        new_text: Some(new_text.to_string()),
        kind: HashlineOpKind::Replace,
        block: false,
    }
}

fn kind_name(kind: HashlineOpKind) -> &'static str {
    match kind {
        HashlineOpKind::Replace => "replace",
        HashlineOpKind::InsertBefore => "insert_before",
        HashlineOpKind::InsertAfter => "insert_after",
        HashlineOpKind::Delete => "delete",
    }
}

fn seed(dir: &Path, name: &str, content: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, content).expect("seed file");
    path
}

fn edit_input(name: &str, ops: Vec<HashlineOp>) -> Value {
    let ops: Vec<Value> = ops
        .into_iter()
        .map(|op| {
            let mut value = json!({
                "start_anchor": op.start_anchor,
                "new_text": op.new_text,
                "kind": kind_name(op.kind),
                "block": op.block
            });
            if let Some(end) = op.end_anchor {
                value["end_anchor"] = Value::String(end);
            }
            value
        })
        .collect();
    json!({"file_path": name, "ops": ops})
}

#[tokio::test]
async fn hashline_edit_applies_span() {
    let dir = tempfile::tempdir().expect("temp dir");
    let original = "alpha\nbeta\ngamma\ndelta\n";
    let file = seed(dir.path(), "notes.txt", original);
    let ops = vec![
        op(&anchor(original, 1), None, "ALPHA"),
        op(&anchor(original, 3), Some(&anchor(original, 4)), "GAMMA"),
    ];

    let ctx = context(dir.path(), "hashline-applies", "hashline-1");
    EditTool::new()
        .execute(edit_input("notes.txt", ops), ctx)
        .await
        .expect("anchored edit");

    assert_eq!(
        std::fs::read(&file).expect("read after edit"),
        b"ALPHA\nbeta\nGAMMA\n",
        "two ops replace one line and an inclusive two-line span"
    );
}

#[tokio::test]
async fn hashline_edit_rejects_stale_anchor() {
    let dir = tempfile::tempdir().expect("temp dir");
    let original = "alpha\nbeta\n";
    let file = seed(dir.path(), "stale.txt", original);
    let stale = anchor(original, 2);
    let stale_tag = stale.split('#').nth(1).expect("tag").to_string();
    std::fs::write(&file, "alpha\nBETA\n").expect("external revision");
    let actual_tag = tag_for(b"BETA").to_string();

    let ctx = context(dir.path(), "hashline-stale", "hashline-1");
    let error = EditTool::new()
        .execute(edit_input("stale.txt", vec![op(&stale, None, "gamma")]), ctx)
        .await
        .expect_err("a stale anchor must be refused");
    let message = format!("{error:#}");

    assert!(
        message.contains(&stale_tag),
        "refusal must name the expected tag {stale_tag}, got: {message}"
    );
    assert!(
        message.contains(&actual_tag),
        "refusal must name the actual tag {actual_tag}, got: {message}"
    );
    assert!(
        message.contains("No changes written to stale.txt"),
        "refusal must say nothing was written, got: {message}"
    );
    assert_eq!(
        std::fs::read(&file).expect("read after refusal"),
        b"alpha\nBETA\n",
        "a refused call must leave the file untouched"
    );
}

#[tokio::test]
async fn hashline_edit_refuses_an_existing_move_destination() {
    let dir = tempfile::tempdir().expect("temp dir");
    let source = seed(dir.path(), "source.txt", "source\n");
    let destination = seed(dir.path(), "taken.txt", "taken\n");

    let error = EditTool::new()
        .execute(
            json!({"file_path": "source.txt", "move_to": "taken.txt"}),
            context(dir.path(), "hashline-move-taken", "hashline-1"),
        )
        .await
        .expect_err("an existing destination must be refused");
    let message = format!("{error:#}");

    assert!(message.contains("already exists"), "{message}");
    assert_eq!(std::fs::read_to_string(&source).expect("source"), "source\n");
    assert_eq!(
        std::fs::read_to_string(&destination).expect("destination"),
        "taken\n",
        "the destination must not be overwritten"
    );
}

#[tokio::test]
async fn hashline_edit_rejects_unknown_fields_and_missing_new_text() {
    let dir = tempfile::tempdir().expect("temp dir");
    let original = "alpha\nbeta\ngamma\n";
    let file = seed(dir.path(), "guard.txt", original);
    let line2 = anchor(original, 2);

    // Unknown keys such as `op`/`content` must error instead of silently deleting the line.
    let unknown_err = EditTool::new()
        .execute(
            json!({
                "file_path": "guard.txt",
                "ops": [{"op": "replace", "start_anchor": line2, "content": "BETA"}]
            }),
            context(dir.path(), "hashline-unknown", "hashline-1"),
        )
        .await
        .expect_err("unknown op fields must be rejected");
    assert!(
        format!("{unknown_err:#}").contains("unknown field"),
        "unexpected error: {unknown_err:#}"
    );
    assert_eq!(std::fs::read_to_string(&file).expect("unchanged"), original);

    // Omitting `new_text` on default `replace` must error instead of deleting the line.
    let missing_err = EditTool::new()
        .execute(
            json!({"file_path": "guard.txt", "ops": [{"start_anchor": line2}]}),
            context(dir.path(), "hashline-missing-text", "hashline-2"),
        )
        .await
        .expect_err("omitted new_text on replace must be rejected");
    assert!(
        format!("{missing_err:#}").contains("`new_text` is required"),
        "unexpected error: {missing_err:#}"
    );
    assert_eq!(std::fs::read_to_string(&file).expect("unchanged"), original);

    // Explicit `kind: "delete"` without `new_text` deletes the span.
    EditTool::new()
        .execute(
            json!({"file_path": "guard.txt", "ops": [{"start_anchor": line2, "kind": "delete"}]}),
            context(dir.path(), "hashline-explicit-delete", "hashline-3"),
        )
        .await
        .expect("explicit delete without new_text succeeds");
    assert_eq!(std::fs::read_to_string(&file).expect("deleted"), "alpha\ngamma\n");

    // Explicit empty `new_text: ""` on replace also deletes the span.
    let line1 = anchor("alpha\ngamma\n", 1);
    EditTool::new()
        .execute(
            json!({"file_path": "guard.txt", "ops": [{"start_anchor": line1, "new_text": ""}]}),
            context(dir.path(), "hashline-empty-replace", "hashline-4"),
        )
        .await
        .expect("explicit empty new_text succeeds");
    assert_eq!(std::fs::read_to_string(&file).expect("deleted"), "gamma\n");
}

/// Text put into a file that ends its lines with CRLF gets them too, also past
/// a last line that has no line end.
#[tokio::test]
async fn hashline_edit_keeps_crlf_line_ends() {
    let dir = tempfile::tempdir().expect("temp dir");
    let kind = |line: usize, content: &str, kind: HashlineOpKind, text: &str| HashlineOp {
        kind,
        ..op(&anchor(content, line), None, text)
    };
    let closed = "a\r\nb\r\nc\r\n";
    let open = "a\r\nb";
    for (name, content, ops, expected) in [
        (
            "closed.txt",
            closed,
            vec![
                kind(1, closed, HashlineOpKind::InsertBefore, "0\n1"),
                kind(2, closed, HashlineOpKind::Replace, "B\nB2"),
                kind(3, closed, HashlineOpKind::InsertAfter, "d\ne"),
            ],
            "0\r\n1\r\na\r\nB\r\nB2\r\nc\r\nd\r\ne\r\n",
        ),
        (
            "open.txt",
            open,
            vec![kind(2, open, HashlineOpKind::InsertAfter, "c\nd")],
            "a\r\nb\r\nc\r\nd",
        ),
        (
            "open-delete.txt",
            open,
            vec![kind(2, open, HashlineOpKind::Delete, "")],
            "a",
        ),
    ] {
        let file = seed(dir.path(), name, content);
        EditTool::new()
            .execute(edit_input(name, ops), context(dir.path(), "hashline-crlf", name))
            .await
            .expect("anchored edit");
        assert_eq!(std::fs::read_to_string(&file).expect("read after edit"), expected);
    }
}
