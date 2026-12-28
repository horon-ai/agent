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

#[tokio::test]
async fn hashline_edit_handles_bom_crlf_korean_blank_lines_and_last_line_delete() {
    let dir = tempfile::tempdir().expect("temp dir");
    // UTF-8 BOM + CRLF + Korean without trailing newline: deleting the last line
    // must keep the BOM and leave no orphaned bare `\r` at EOF.
    let bom_crlf = "\u{feff}첫째줄\r\n둘째줄\r\n셋째줄";
    let body = bom_crlf.strip_prefix('\u{feff}').expect("bom");
    let file = seed(dir.path(), "korean_bom.txt", bom_crlf);

    let out_of_order = vec![
        HashlineOp {
            kind: HashlineOpKind::Delete,
            ..op(&anchor(body, 3), None, "")
        },
        op(&anchor(body, 1), None, "새첫줄\n추가줄"),
    ];
    EditTool::new()
        .execute(
            edit_input("korean_bom.txt", out_of_order),
            context(dir.path(), "hashline-bom-korean", "c1"),
        )
        .await
        .expect("out-of-order BOM+CRLF Korean edit");
    assert_eq!(
        std::fs::read_to_string(&file).expect("read bom crlf"),
        "\u{feff}새첫줄\r\n추가줄\r\n둘째줄"
    );

    // LF file receiving CRLF new_text must not leak stray `\r`, and a single
    // `"\n"` inserts one blank line instead of being dropped as empty.
    let lf = "하나\n둘\n";
    let lf_file = seed(dir.path(), "lf_korean.txt", lf);
    let lf_ops = vec![
        op(&anchor(lf, 1), None, "변경1\r\n변경2\r\n"),
        HashlineOp {
            kind: HashlineOpKind::InsertAfter,
            ..op(&anchor(lf, 2), None, "\n")
        },
    ];
    EditTool::new()
        .execute(
            edit_input("lf_korean.txt", lf_ops),
            context(dir.path(), "hashline-lf-crlf-input", "c2"),
        )
        .await
        .expect("LF file normalizes CRLF new_text and preserves single blank line");
    assert_eq!(
        std::fs::read_to_string(&lf_file).expect("read lf"),
        "변경1\n변경2\n둘\n\n"
    );

    // Replace mode on line 1 of a UTF-8 BOM + CRLF Korean file preserves the BOM.
    let replace_file = seed(dir.path(), "bom_replace.txt", "\u{feff}머리말\r\n본문\r\n");
    EditTool::new()
        .execute(
            json!({
                "file_path": "bom_replace.txt",
                "old_string": "머리말\n본문",
                "new_string": "새머리말\n새본문"
            }),
            context(dir.path(), "replace-bom-korean", "c3"),
        )
        .await
        .expect("replace mode preserves BOM on line 1");
    assert_eq!(
        std::fs::read_to_string(&replace_file).expect("read replace bom"),
        "\u{feff}새머리말\r\n새본문\r\n"
    );
}

#[tokio::test]
async fn hashline_edit_rebases_both_span_anchors_rejects_stale_end_overlap_and_overflow() {
    let dir = tempfile::tempdir().expect("temp dir");
    let original = "가나다\n라마바\n사아자\n차카타\n";
    let file = seed(dir.path(), "shift.txt", original);
    let start_a = anchor(original, 1);
    let end_a = anchor(original, 3);

    // Insert 2 lines at the top externally: line 1 ("가나다") moves to line 3,
    // which equals the original end_anchor line number (3). Both start and end
    // must rebase (3..=5), not collapse to 3..=3.
    std::fs::write(&file, "머리1\n머리2\n가나다\n라마바\n사아자\n차카타\n").expect("external shift");
    let output = EditTool::new()
        .execute(
            edit_input("shift.txt", vec![op(&start_a, Some(&end_a), "대체됨")]),
            context(dir.path(), "hashline-rebase-both", "c1"),
        )
        .await
        .expect("both start and end anchors rebase across shift");
    assert_eq!(
        std::fs::read_to_string(&file).expect("after rebased span"),
        "머리1\n머리2\n대체됨\n차카타\n"
    );
    assert!(
        output.output.contains("rebased to line 3") && output.output.contains("rebased to line 5"),
        "expected both rebase notes: {}",
        output.output
    );

    // Same line number with a wrong end_anchor tag must be rejected, never ignored.
    let current = std::fs::read_to_string(&file).expect("current");
    let valid_line2 = anchor(&current, 2);
    let bogus_end_line2 = "2#ffff";
    let stale_end = EditTool::new()
        .execute(
            edit_input("shift.txt", vec![op(&valid_line2, Some(bogus_end_line2), "x")]),
            context(dir.path(), "hashline-stale-same-line-end", "c2"),
        )
        .await
        .expect_err("stale end_anchor tag on same line must fail");
    assert!(format!("{stale_end:#}").contains("stale"), "{stale_end:#}");

    // Overlapping spans must refuse and leave the file untouched.
    let overlap = EditTool::new()
        .execute(
            edit_input(
                "shift.txt",
                vec![
                    op(&anchor(&current, 1), Some(&anchor(&current, 3)), "A"),
                    op(&anchor(&current, 2), Some(&anchor(&current, 4)), "B"),
                ],
            ),
            context(dir.path(), "hashline-overlap", "c3"),
        )
        .await
        .expect_err("overlapping ops must fail");
    assert!(format!("{overlap:#}").contains("spans overlap"), "{overlap:#}");

    // Huge line number near usize::MAX must reject cleanly without overflow panic.
    let overflow = EditTool::new()
        .execute(
            edit_input("shift.txt", vec![op(&format!("{}#0000", usize::MAX), None, "x")]),
            context(dir.path(), "hashline-overflow", "c4"),
        )
        .await
        .expect_err("out-of-range usize::MAX anchor must fail cleanly");
    assert!(format!("{overflow:#}").contains("has 4 line(s)"), "{overflow:#}");
    assert_eq!(std::fs::read_to_string(&file).expect("unchanged"), current);
}

#[tokio::test]
async fn hashline_edit_refuses_fifo_and_dangling_symlink_move_destination() {
    let dir = tempfile::tempdir().expect("temp dir");
    let source = seed(dir.path(), "src.txt", "hello\n");

    let fifo = dir.path().join("pipe.txt");
    if std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|status| status.success() && fifo.exists())
    {
        let fifo_err = EditTool::new()
            .execute(
                json!({"file_path": "pipe.txt", "ops": [{"start_anchor": "1#0000", "new_text": "x"}]}),
                context(dir.path(), "hashline-fifo", "c1"),
            )
            .await
            .expect_err("FIFO edit must fail immediately");
        assert!(
            format!("{fifo_err:#}").contains("named pipe") || format!("{fifo_err:#}").contains("not a regular file"),
            "{fifo_err:#}"
        );
    }

    let missing_target = dir.path().join("never_create.txt");
    let dangling = dir.path().join("dangling_dest.txt");
    if std::process::Command::new("ln")
        .args(["-s", missing_target.to_str().unwrap(), dangling.to_str().unwrap()])
        .status()
        .is_ok_and(|status| status.success())
    {
        let move_err = EditTool::new()
            .execute(
                json!({"file_path": "src.txt", "move_to": "dangling_dest.txt"}),
                context(dir.path(), "hashline-dangling-dest", "c2"),
            )
            .await
            .expect_err("dangling symlink move_to must be refused");
        assert!(format!("{move_err:#}").contains("already exists"), "{move_err:#}");
        assert!(
            !missing_target.exists(),
            "refused move_to must not create the dangling symlink target"
        );
        assert_eq!(std::fs::read_to_string(&source).expect("source intact"), "hello\n");

        // Dangling symlink as file_path reports a dangling symbolic link error
        // instead of misreporting it as absent.
        let src_err = EditTool::new()
            .execute(
                json!({"file_path": "dangling_dest.txt", "ops": [{"start_anchor": "1#0000", "new_text": "x"}]}),
                context(dir.path(), "hashline-dangling-src", "c3"),
            )
            .await
            .expect_err("dangling symlink file_path must be refused");
        assert!(format!("{src_err:#}").contains("dangling symbolic link"), "{src_err:#}");
    }
}

#[tokio::test]
async fn hashline_edit_attaches_file_diffs_for_edit_move_delete_and_roundtrips_undo_redo() {
    let dir = tempfile::tempdir().expect("temp dir");
    let original = "\u{feff}첫째줄\r\n둘째줄\r\n";
    let body = original.strip_prefix('\u{feff}').expect("bom");
    let file = seed(dir.path(), "kr.txt", original);
    let session = "hashline-file-diffs-undo";

    // Plain edit populates `file_diffs` metadata for ACP/editor diff views.
    let edited = EditTool::new()
        .execute(
            edit_input("kr.txt", vec![op(&anchor(body, 1), None, "고친첫줄")]),
            context(dir.path(), session, "c1"),
        )
        .await
        .expect("edit succeeds");
    let diffs = edited
        .metadata
        .as_ref()
        .and_then(|meta| meta.get("file_diffs"))
        .and_then(|v| v.as_array())
        .expect("hashline edit must attach file_diffs metadata");
    assert_eq!(diffs.len(), 1);
    assert_eq!(diffs[0]["old_text"], original);
    assert_eq!(diffs[0]["new_text"], "\u{feff}고친첫줄\r\n둘째줄\r\n");

    // `undo` and `redo` preserve BOM + CRLF + Korean bytes verbatim.
    crate::tool::undo::UndoTool::new()
        .execute(json!({}), context(dir.path(), session, "c2"))
        .await
        .expect("undo edit");
    assert_eq!(std::fs::read_to_string(&file).expect("after undo"), original);
    crate::tool::undo::RedoTool::new()
        .execute(json!({}), context(dir.path(), session, "c3"))
        .await
        .expect("redo edit");
    assert_eq!(
        std::fs::read_to_string(&file).expect("after redo"),
        "\u{feff}고친첫줄\r\n둘째줄\r\n"
    );

    // Move attaches `old_path` + new `path`, and undo/redo moves it back and forth.
    let moved_path = dir.path().join("이동됨.txt");
    let moved = EditTool::new()
        .execute(
            json!({"file_path": "kr.txt", "move_to": "이동됨.txt"}),
            context(dir.path(), session, "c4"),
        )
        .await
        .expect("move succeeds");
    let move_diffs = moved
        .metadata
        .as_ref()
        .and_then(|meta| meta.get("file_diffs"))
        .and_then(|v| v.as_array())
        .expect("move attaches file_diffs");
    assert!(move_diffs[0]["old_path"].as_str().unwrap().ends_with("kr.txt"));
    assert!(move_diffs[0]["path"].as_str().unwrap().ends_with("이동됨.txt"));
    assert!(!file.exists() && moved_path.exists());

    crate::tool::undo::UndoTool::new()
        .execute(json!({}), context(dir.path(), session, "c5"))
        .await
        .expect("undo move");
    assert!(file.exists() && !moved_path.exists());
    assert_eq!(
        std::fs::read_to_string(&file).expect("restored after undo move"),
        "\u{feff}고친첫줄\r\n둘째줄\r\n"
    );

    // Delete attaches `deleted: true` and `new_text: ""`.
    let deleted = EditTool::new()
        .execute(
            json!({"file_path": "kr.txt", "delete": true}),
            context(dir.path(), session, "c6"),
        )
        .await
        .expect("delete succeeds");
    let del_diffs = deleted
        .metadata
        .as_ref()
        .and_then(|meta| meta.get("file_diffs"))
        .and_then(|v| v.as_array())
        .expect("delete attaches file_diffs");
    assert_eq!(del_diffs[0]["deleted"], true);
    assert_eq!(del_diffs[0]["new_text"], "");
    assert!(!file.exists());
}
