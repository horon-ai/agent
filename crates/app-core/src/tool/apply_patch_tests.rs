#![allow(clippy::await_holding_lock)]
use super::*;
use crate::tool::undo::UndoTool;
use serde_json::json;
use std::path::Path;

// Issue #604: apply_patch can delete by absolute path, so it is a second route
// to the same damage the bash gate blocks. `ToolContext::resolve_path` passes
// absolute paths through unchanged, so nothing else bounds it.

#[tokio::test]
async fn apply_patch_refuses_to_delete_a_protected_path() {
    let temp = tempfile::tempdir().expect("temp home");
    let home = temp.path().to_path_buf();
    let previous = std::env::var("HOME").ok();
    // SAFETY: single-threaded test setup; restored below.
    unsafe { std::env::set_var("HOME", &home) };

    // A credential file inside the protected ~/.ssh directory.
    let ssh = home.join(".ssh");
    std::fs::create_dir_all(&ssh).expect("ssh dir");
    let key = ssh.join("id_ed25519");
    std::fs::write(&key, "PRIVATE KEY").expect("key");

    let patch = format!("*** Begin Patch\n*** Delete File: {}\n*** End Patch", key.display());
    let result = ApplyPatchTool
        .execute(
            serde_json::json!({ "patch_text": patch }),
            ToolContext {
                session_id: "patch-gate".to_string(),
                message_id: "m".to_string(),
                tool_call_id: "c".to_string(),
                working_dir: Some(std::path::PathBuf::from("/tmp")),
                stdin_request_tx: None,
                graceful_shutdown_signal: None,
                execution_mode: crate::tool::ToolExecutionMode::Direct,
            },
        )
        .await;

    match previous {
        Some(value) => unsafe { std::env::set_var("HOME", value) },
        None => unsafe { std::env::remove_var("HOME") },
    }

    let output = result.expect("the tool should report, not error out");
    assert!(
        format!("{output:?}").contains("refused"),
        "expected a refusal in the output: {output:?}"
    );
    assert!(key.exists(), "apply_patch must not delete a protected credential file");
}

// Issue #595: unified diffs used to splice by offset and count alone, so a
// stale patch replaced whatever happened to sit at that line. These tests go
// through the public `apply_patch` entry point, which routes `---`/`+++` text
// to the unified-diff applier.

struct TestEnv {
    _home: tempfile::TempDir,
    previous: Option<std::ffi::OsString>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl TestEnv {
    fn new() -> Self {
        let lock = crate::storage::lock_test_env();
        let home = tempfile::tempdir().expect("temp home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        Self {
            _home: home,
            previous,
            _lock: lock,
        }
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
    }
}

fn ctx(dir: &Path, session: &str) -> crate::tool::ToolContext {
    crate::tool::ToolContext {
        session_id: session.to_string(),
        message_id: "unified-patch".to_string(),
        tool_call_id: "unified-patch".to_string(),
        working_dir: Some(dir.to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::tool::ToolExecutionMode::Direct,
    }
}

fn body(output: &crate::tool::ToolOutput) -> String {
    output.output.clone()
}

async fn run_patch(dir: &Path, session: &str, patch: &str) -> crate::tool::ToolOutput {
    ApplyPatchTool
        .execute(json!({ "patch_text": patch }), ctx(dir, session))
        .await
        .expect("the tool reports in its output")
}

#[tokio::test]
async fn unified_patch_applies_declared_hunk_and_undo_restores_bytes() {
    let _env = TestEnv::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let file = dir.path().join("sample.txt");
    std::fs::write(&file, "header\nkeep this\nold title\n").expect("seed");
    let session = "unified-patch-happy-undo";

    let output = run_patch(
        dir.path(),
        session,
        "--- a/sample.txt\n+++ b/sample.txt\n@@ -3,1 +3,1 @@\n-old title\n+new title\n",
    )
    .await;

    assert!(
        body(&output).contains("✓ sample.txt: modified (1 hunks)"),
        "{}",
        body(&output)
    );
    assert_eq!(output.verdict, Some(crate::tool::ToolVerdict::Ok));
    assert_eq!(
        std::fs::read(&file).expect("patched file"),
        b"header\nkeep this\nnew title\n"
    );

    UndoTool::new()
        .execute(json!({}), ctx(dir.path(), session))
        .await
        .expect("the local write is undoable");
    assert_eq!(
        std::fs::read(&file).expect("restored file"),
        b"header\nkeep this\nold title\n"
    );
}

#[tokio::test]
async fn unified_patch_preflights_every_file_before_writing() {
    let _env = TestEnv::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let modified = dir.path().join("modify.txt");
    let deleted = dir.path().join("delete.txt");
    let failed = dir.path().join("fail.txt");
    std::fs::write(&modified, "one\ntwo\n").expect("modify");
    std::fs::write(&deleted, "gone\n").expect("delete");
    std::fs::write(&failed, "stable\n").expect("fail");
    let created = dir.path().join("created.txt");
    let session = "unified-patch-preflight";

    let patch = "--- a/modify.txt\n+++ b/modify.txt\n@@ -1,1 +1,1 @@\n-one\n+ONE\n\
--- /dev/null\n+++ b/created.txt\n@@ -0,0 +1,1 @@\n+created\n\
--- a/delete.txt\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-gone\n\
--- a/fail.txt\n+++ b/fail.txt\n@@ -1,1 +1,1 @@\n-stale\n+changed\n";
    let output = run_patch(dir.path(), session, patch).await;
    let text = body(&output);

    assert!(text.contains("✗ fail.txt: "), "{text}");
    assert!(text.contains("No files changed"), "{text}");
    assert!(
        !text.contains('✓'),
        "no file may be written before preflight finishes: {text}"
    );
    assert_eq!(output.verdict, Some(crate::tool::ToolVerdict::Failed));
    assert_eq!(std::fs::read(&modified).expect("modify unchanged"), b"one\ntwo\n");
    assert_eq!(std::fs::read(&deleted).expect("delete unchanged"), b"gone\n");
    assert_eq!(std::fs::read(&failed).expect("failed unchanged"), b"stable\n");
    assert!(
        !created.exists(),
        "a planned creation must not land after a later file fails"
    );

    let error = UndoTool::new()
        .execute(json!({}), ctx(dir.path(), session))
        .await
        .expect_err("a failed preflight records no undo unit");
    assert!(error.to_string().contains("Nothing to undo"), "{error}");
}

#[tokio::test]
async fn envelope_patch_keeps_crlf_and_a_missing_final_newline() {
    let _env = TestEnv::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let partial = dir.path().join("partial.txt");
    let context = dir.path().join("context.txt");
    let mixed = dir.path().join("mixed.txt");
    let bare = dir.path().join("bare.txt");
    std::fs::write(&partial, "alpha\r\nbeta\r\ngamma\r\n").expect("seed");
    std::fs::write(&context, "alpha\r\nbeta\r\ngamma\r\n").expect("seed");
    std::fs::write(&mixed, "one\r\ntwo\nthree\r\n").expect("seed");
    std::fs::write(&bare, "no newline at end").expect("seed");

    let output = run_patch(
        dir.path(),
        "envelope-endings",
        "*** Begin Patch\n*** Update File: partial.txt\n@@\n-beta\n+BETA\n\
*** Update File: context.txt\n@@\n alpha\n-beta\n+BETA\n+inserted\n gamma\n\
*** Update File: mixed.txt\n@@\n one\n-two\n+TWO\n three\n\
*** Update File: bare.txt\n@@\n-no newline at end\n+replaced\n*** End Patch",
    )
    .await;

    assert!(!body(&output).contains('✗'), "{}", body(&output));
    assert_eq!(std::fs::read(&partial).expect("partial"), b"alpha\r\nBETA\r\ngamma\r\n");
    assert_eq!(
        std::fs::read(&context).expect("context"),
        b"alpha\r\nBETA\r\ninserted\r\ngamma\r\n"
    );
    assert_eq!(
        std::fs::read(&mixed).expect("mixed"),
        b"one\r\nTWO\nthree\r\n",
        "the unchanged lines of a mixed file keep their bytes"
    );
    assert_eq!(std::fs::read(&bare).expect("bare"), b"replaced");
}

#[tokio::test]
async fn envelope_patch_refuses_context_with_another_indentation() {
    let _env = TestEnv::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let file = dir.path().join("code.py");
    let original = "class A:\n    def f(self):\n        b = 2\n        c = 3\n";
    std::fs::write(&file, original).expect("seed");

    let refused = run_patch(
        dir.path(),
        "envelope-indentation",
        "*** Begin Patch\n*** Update File: code.py\n@@\n   b = 2\n-  c = 3\n+  c = 4\n*** End Patch",
    )
    .await;
    assert_eq!(refused.verdict, Some(crate::tool::ToolVerdict::Failed));
    assert_eq!(std::fs::read_to_string(&file).expect("unchanged"), original);

    // The `@@` anchor is never written, so it may leave its indentation out.
    let applied = run_patch(
        dir.path(),
        "envelope-indentation",
        "*** Begin Patch\n*** Update File: code.py\n@@ def f(self):\n         b = 2\n-        c = 3\n+        c = 4\n*** End Patch",
    )
    .await;
    assert!(!body(&applied).contains('✗'), "{}", body(&applied));
    assert_eq!(
        std::fs::read_to_string(&file).expect("patched"),
        "class A:\n    def f(self):\n        b = 2\n        c = 4\n"
    );
}

#[tokio::test]
async fn edits_of_the_first_line_keep_a_byte_order_mark() {
    let _env = TestEnv::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let file = dir.path().join("Program.cs");
    std::fs::write(&file, "\u{feff}using System;\nend\n").expect("seed");
    let session = "byte-order-mark";

    let listing = crate::tool::read::ReadTool::new()
        .execute(
            json!({"file_path": "Program.cs", "hashline": true}),
            ctx(dir.path(), session),
        )
        .await
        .expect("read")
        .output;
    let anchor = listing
        .trim_start()
        .split(':')
        .next()
        .expect("first anchor")
        .to_string();
    crate::tool::edit::EditTool::new()
        .execute(
            json!({"file_path": "Program.cs", "ops": [{"start_anchor": anchor, "new_text": "using System.IO;"}]}),
            ctx(dir.path(), session),
        )
        .await
        .expect("the anchor `read` printed is accepted");
    let patched = run_patch(
        dir.path(),
        session,
        "*** Begin Patch\n*** Update File: Program.cs\n@@\n using System.IO;\n-end\n+END\n*** End Patch",
    )
    .await;

    assert!(!listing.contains('\u{feff}'), "{listing:?}");
    assert!(!body(&patched).contains('✗'), "{}", body(&patched));
    assert_eq!(
        std::fs::read_to_string(&file).expect("edited"),
        "\u{feff}using System.IO;\nEND\n"
    );
}

#[tokio::test]
async fn preflight_rejects_non_regular_targets_before_mutating_earlier_korean_files() {
    let _env = TestEnv::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let good = dir.path().join("한글.txt");
    let original = "첫째줄\n둘째줄\n";
    std::fs::write(&good, original).expect("seed good");
    std::fs::create_dir(dir.path().join("existing_dir")).expect("mkdir");

    // Hunk 1 is valid, Hunk 2 tries to overwrite or delete a directory -> preflight must leave 한글.txt untouched.
    for second_hunk in [
        "*** Add File: existing_dir\n+nope",
        "*** Delete File: existing_dir",
        "*** Update File: 한글.txt\n*** Move to: existing_dir\n@@\n-첫째줄\n+변경",
    ] {
        let patch =
            format!("*** Begin Patch\n*** Update File: 한글.txt\n@@\n-둘째줄\n+수정됨\n{second_hunk}\n*** End Patch");
        let out = run_patch(dir.path(), "preflight-non-regular", &patch).await;
        assert_eq!(out.verdict, Some(crate::tool::ToolVerdict::Failed), "{second_hunk}");
        assert_eq!(
            std::fs::read_to_string(&good).expect("read good"),
            original,
            "earlier hunk must stay untouched when preflight rejects {second_hunk}"
        );
    }

    // FIFO destination must also be rejected before mutating 한글.txt or blocking.
    let fifo = dir.path().join("pipe.fifo");
    if std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|s| s.success() && fifo.exists())
    {
        let patch = "*** Begin Patch\n*** Update File: 한글.txt\n@@\n-둘째줄\n+수정됨\n*** Add File: pipe.fifo\n+blocked\n*** End Patch";
        let err = ApplyPatchTool
            .execute(json!({ "patch_text": patch }), ctx(dir.path(), "preflight-fifo"))
            .await
            .expect_err("FIFO destination must be rejected");
        assert!(
            err.to_string().contains("named pipe") || err.to_string().contains("not a regular file"),
            "{err}"
        );
        assert_eq!(std::fs::read_to_string(&good).expect("read good"), original);
    }
}

#[tokio::test]
async fn self_move_preserves_file_and_preflight_blocks_file_parent_and_generated_overwrite() {
    let _env = TestEnv::new();
    let dir = tempfile::tempdir().expect("temp dir");
    let target = dir.path().join("한글.txt");
    std::fs::write(&target, "첫째줄\n둘째줄\n").expect("seed target");

    // Moving a file onto an alias of itself (`./한글.txt`) must update in place without deleting it.
    let self_move =
        "*** Begin Patch\n*** Update File: 한글.txt\n*** Move to: ./한글.txt\n@@\n-둘째줄\n+수정됨\n*** End Patch";
    let out = run_patch(dir.path(), "self-move", self_move).await;
    assert_ne!(out.verdict, Some(crate::tool::ToolVerdict::Failed), "{}", out.output);
    assert_eq!(
        std::fs::read_to_string(&target).expect("file must still exist after self-move"),
        "첫째줄\n수정됨\n"
    );

    // AddFile whose parent is an existing regular file must fail preflight before mutating earlier hunks.
    let parent_file = dir.path().join("not_a_dir");
    std::fs::write(&parent_file, "blocker").expect("seed blocker");
    let bad_parent = "*** Begin Patch\n*** Update File: 한글.txt\n@@\n-수정됨\n+변하면안됨\n*** Add File: not_a_dir/child.txt\n+nope\n*** End Patch";
    let out = run_patch(dir.path(), "bad-parent", bad_parent).await;
    assert_eq!(out.verdict, Some(crate::tool::ToolVerdict::Failed));
    assert_eq!(std::fs::read_to_string(&target).expect("unchanged"), "첫째줄\n수정됨\n");

    // Unified diff deleting a directory or creating under a regular file must also fail preflight atomically.
    std::fs::create_dir(dir.path().join("keep_dir")).expect("mkdir");
    for bad_unified in [
        "--- a/한글.txt\n+++ b/한글.txt\n@@ -1,2 +1,2 @@\n 첫째줄\n-수정됨\n+변하면안됨\n--- a/keep_dir\n+++ /dev/null\n",
        "--- a/한글.txt\n+++ b/한글.txt\n@@ -1,2 +1,2 @@\n 첫째줄\n-수정됨\n+변하면안됨\n--- /dev/null\n+++ b/not_a_dir/child.txt\n@@ -0,0 +1 @@\n+nope\n",
    ] {
        let out = run_patch(dir.path(), "bad-unified", bad_unified).await;
        assert_eq!(out.verdict, Some(crate::tool::ToolVerdict::Failed), "{bad_unified}");
        assert_eq!(std::fs::read_to_string(&target).expect("unchanged"), "첫째줄\n수정됨\n");
    }

    // Overwriting an existing @generated file via AddFile must be refused by generated_guard.
    let generated = dir.path().join("schema.rs");
    std::fs::write(&generated, "// @generated by codegen\npub struct X;\n").expect("seed generated");
    let overwrite_gen = "*** Begin Patch\n*** Add File: schema.rs\n+pub struct Replaced;\n*** End Patch";
    let err = ApplyPatchTool
        .execute(json!({ "patch_text": overwrite_gen }), ctx(dir.path(), "gen-overwrite"))
        .await
        .expect_err("AddFile overwriting existing @generated file must be refused");
    assert!(err.to_string().contains("auto-generated"), "{err}");
    assert!(
        std::fs::read_to_string(&generated)
            .expect("read")
            .contains("@generated")
    );
}

#[test]
fn names_in_a_diff_are_read_as_git_writes_them() {
    use crate::tool::patch::git_headers::{name, same_path};
    assert_eq!(name("a/x y.txt\t2026-01-01"), "a/x y.txt");
    assert_eq!(name("\"b/\\355\\225\\234 \\\"q\\\"\\\\.txt\"\t"), "b/한 \"q\"\\.txt");
    // Not a name in quotes: it does not end, or is no text.
    assert_eq!(name("\"b/x"), "\"b/x");
    assert_eq!(name("\"b/\\377\""), "\"b/\\377\"");

    assert_eq!(same_path("diff --git a/x y.txt b/x y.txt").as_deref(), Some("x y.txt"));
    let quoted = "diff --git \"a/\\355\\225\\234\" \"b/\\355\\225\\234\"";
    assert_eq!(same_path(quoted).as_deref(), Some("한"));
    assert_eq!(same_path("diff --git a/x b/yy"), None);
    assert_eq!(same_path("diff --git "), None);
}

#[test]
fn a_patch_follows_the_spelling_of_a_file_with_letters_in_pieces() {
    let chunk = UpdateFileChunk {
        change_context: None,
        old_lines: vec!["첫째".into(), "둘째".into()],
        new_lines: vec!["첫째".into(), "셋째".into()],
        is_end_of_file: false,
    };
    let updated = compute_update(&names::in_pieces("첫째\n둘째\n끝\n"), Path::new("f.txt"), &[chunk]);
    assert_eq!(updated.unwrap(), names::in_pieces("첫째\n셋째\n끝\n"));

    // A mixed NFC/NFD file with two chunks and an NFD @@ context anchor keeps NFC
    // in the NFC chunk and NFD in the NFD chunk.
    let mixed = format!("첫째\n{}\n{}\n", names::in_pieces("제목"), names::in_pieces("둘째"));
    let chunks = [
        UpdateFileChunk {
            change_context: None,
            old_lines: vec!["첫째".into()],
            new_lines: vec!["하나".into()],
            is_end_of_file: false,
        },
        UpdateFileChunk {
            change_context: Some("제목".into()),
            old_lines: vec!["둘째".into()],
            new_lines: vec!["셋째".into()],
            is_end_of_file: false,
        },
    ];
    let updated = compute_update(&mixed, Path::new("f.txt"), &chunks).expect("mixed file patch");
    assert_eq!(
        updated,
        format!("하나\n{}\n{}\n", names::in_pieces("제목"), names::in_pieces("셋째"))
    );
}

/// What `git diff` prints, with the changes that have no hunks.
#[tokio::test]
async fn a_git_diff_applies_with_quoted_names_and_empty_files() {
    let _env = TestEnv::new();
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("한.txt"), "one\n").unwrap();
    std::fs::write(dir.path().join("gone.txt"), "").unwrap();
    let patch = "diff --git \"a/\\355\\225\\234.txt\" \"b/\\355\\225\\234.txt\"\nold mode 100644\nnew mode 100755\nindex 5626abf..814f4a4\n--- \"a/\\355\\225\\234.txt\"\n+++ \"b/\\355\\225\\234.txt\"\n@@ -1 +1,2 @@\n one\n+two\ndiff --git a/new empty.txt b/new empty.txt\nnew file mode 100644\nindex 0000000..e69de29\ndiff --git a/gone.txt b/gone.txt\ndeleted file mode 100644\nindex e69de29..0000000\n";
    let output = run_patch(dir.path(), "git-diff", patch).await;
    let text = body(&output);
    assert!(
        text.contains("한.txt: modified (1 hunks); mode 100755 not set"),
        "{text}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("한.txt")).unwrap(),
        "one\ntwo\n"
    );
    assert_eq!(std::fs::read_to_string(dir.path().join("new empty.txt")).unwrap(), "");
    assert!(!dir.path().join("gone.txt").exists());
}

/// Leaving a change out would report a patch as applied that is not.
#[tokio::test]
async fn a_git_change_the_tool_cannot_make_fails_the_whole_patch() {
    let _env = TestEnv::new();
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
    let edit = "diff --git a/a.txt b/a.txt\nindex 5626abf..814f4a4 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-one\n+two\n";
    for (change, reason) in [
        (
            "diff --git a/x b/y\nsimilarity index 100%\nrename from x\nrename to y\n",
            "renames x to y",
        ),
        (
            "diff --git a/x b/y\nsimilarity index 100%\ncopy from x\ncopy to y\n",
            "copies x to y",
        ),
        (
            "diff --git a/i.png b/i.png\nindex 1..2 100644\nBinary files a/i.png and b/i.png differ\n",
            "binary file",
        ),
        (
            "diff --git a/a.sh b/a.sh\nold mode 100644\nnew mode 100755\n",
            "only changes a file mode",
        ),
        (
            "diff --git a/l b/l\nnew file mode 120000\nindex 0000000..1\n--- /dev/null\n+++ b/l\n@@ -0,0 +1 @@\n+a.txt\n",
            "symbolic link",
        ),
    ] {
        let input = json!({ "patch_text": format!("{edit}{change}") });
        let error = match ApplyPatchTool.execute(input, ctx(dir.path(), "git-change")).await {
            Ok(output) => panic!("applied: {}", output.output),
            Err(error) => error.to_string(),
        };
        assert!(error.contains(reason), "{error}");
        assert_eq!(std::fs::read_to_string(dir.path().join("a.txt")).unwrap(), "one\n");
    }
}

#[tokio::test]
async fn a_hunk_with_another_line_number_says_where_its_lines_are() {
    let _env = TestEnv::new();
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.txt"), "new\nnew\none\ntwo\n").unwrap();
    let patch = "--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n one\n-two\n+three\n";
    let text = body(&run_patch(dir.path(), "moved-hunk", patch).await);
    assert!(text.contains("the same lines start at line 3"), "{text}");
}
