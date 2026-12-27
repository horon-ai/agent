//! Authoritative, full-file diffs for clients. Keep these in the text result as
//! well as metadata: persisted ToolResult and ToolDone currently carry only text.
use super::ToolOutput;
use horon_agent_harness_api::SessionEditStats;
use similar::{ChangeTag, DiffOp, TextDiff};
use std::time::Duration;

const FILE_TOUCH_PREVIEW_MAX_LINES: usize = 6;
const FILE_TOUCH_PREVIEW_MAX_BYTES: usize = 240;

/// How long one comparison looks for the shortest diff.
///
/// Two large files with little in common take time that grows with the square
/// of their length. A diff cut short is still correct, only longer.
const DIFF_TIME: Duration = Duration::from_millis(200);

/// Compare two texts line by line.
pub(super) fn line_diff<'a>(old: &'a str, new: &'a str) -> TextDiff<'a, 'a, 'a, str> {
    TextDiff::configure().timeout(DIFF_TIME).diff_lines(old, new)
}

/// None means unreadable, not an empty file. Never fabricate its prior text.
pub(super) async fn snapshot(path: &std::path::Path) -> Option<(bool, String)> {
    match super::file_write::read_regular_text(path).await {
        Ok(content) => Some((true, content)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some((false, String::new())),
        Err(_) => None,
    }
}

pub(super) fn unified(old_path: &str, new_path: &str, old: &str, new: &str) -> String {
    unified_with_stats(old_path, new_path, old, new).0
}

pub(super) fn unified_with_stats(old_path: &str, new_path: &str, old: &str, new: &str) -> (String, SessionEditStats) {
    let diff = (old != new).then(|| line_diff(old, new));
    let stats = diff.as_ref().map_or_else(SessionEditStats::default, count_lines);
    (render_unified(old_path, new_path, diff.as_ref()), stats)
}

/// The unified form of a comparison; `None` is a file whose content stayed the same.
pub(super) fn render_unified<'a>(old_path: &str, new_path: &str, diff: Option<&TextDiff<'a, 'a, 'a, str>>) -> String {
    use std::fmt::Write as _;

    // Quote control characters in headers, rather than letting a filename inject
    // extra diff lines. Ordinary paths (including spaces) remain unchanged.
    fn header(path: &str, prefix: &str) -> String {
        let path = if path == "/dev/null" {
            path.to_owned()
        } else {
            format!("{prefix}/{path}")
        };
        let path = path.as_str();
        if path.chars().any(|c| c.is_control() || c == '"' || c == '\\') {
            let mut quoted = String::from("\"");
            for byte in path.bytes() {
                match byte {
                    b'\n' => quoted.push_str("\\n"),
                    b'\r' => quoted.push_str("\\r"),
                    b'\t' => quoted.push_str("\\t"),
                    b'\\' => quoted.push_str("\\\\"),
                    b'"' => quoted.push_str("\\\""),
                    0..=31 | 127..=255 => quoted.push_str(&format!("\\{byte:03o}")),
                    _ => quoted.push(char::from(byte)),
                }
            }
            quoted.push('"');
            quoted
        } else {
            path.to_owned()
        }
    }
    let old_header = header(old_path, "a");
    let new_header = header(new_path, "b");
    let mut output = format!("--- {old_header}\n+++ {new_header}\n");
    let Some(diff) = diff else {
        return output;
    };
    // Rendered here because the crate's own `Display` borrows the comparison for
    // as long as the compared texts live, and a caller still needs those.
    for hunk in diff.unified_diff().context_radius(3).iter_hunks() {
        // Writing to a String cannot fail.
        let _infallible = writeln!(output, "{}", hunk.header());
        for change in hunk.iter_changes() {
            let _infallible = write!(output, "{}{}", change.tag(), change.value());
            if change.missing_newline() {
                output.push_str("\n\\ No newline at end of file\n");
            }
        }
    }
    output
}

/// Lines a diff adds and removes.
pub(super) fn count_lines(diff: &TextDiff<'_, '_, '_, str>) -> SessionEditStats {
    let mut stats = SessionEditStats::default();
    for op in diff.ops() {
        match *op {
            DiffOp::Equal { .. } => {}
            DiffOp::Delete { old_len, .. } => stats.removed += old_len as u64,
            DiffOp::Insert { new_len, .. } => stats.added += new_len as u64,
            DiffOp::Replace { old_len, new_len, .. } => {
                stats.removed += old_len as u64;
                stats.added += new_len as u64;
            }
        }
    }
    stats
}

/// The changed lines of a diff in short form, `42- old` and `42+ new`.
///
/// Blank lines are left out, and at most `max_lines` are shown.
pub(super) fn summary<'a>(diff: &TextDiff<'a, 'a, 'a, str>, max_lines: usize) -> String {
    use std::fmt::Write as _;

    let mut output = String::new();
    let mut shown = 0;
    let (mut old_line, mut new_line) = (0usize, 0usize);
    for change in diff.iter_all_changes() {
        let (line, sign) = match change.tag() {
            ChangeTag::Equal => {
                old_line += 1;
                new_line += 1;
                continue;
            }
            ChangeTag::Delete => {
                old_line += 1;
                (old_line, '-')
            }
            ChangeTag::Insert => {
                new_line += 1;
                (new_line, '+')
            }
        };
        let content = change.value().trim();
        if content.is_empty() {
            continue;
        }
        if shown == max_lines {
            output.push_str("...\n");
            break;
        }
        // Writing to a String cannot fail.
        let _infallible = writeln!(output, "{line}{sign} {content}");
        shown += 1;
    }
    output.truncate(output.trim_end().len());
    output
}

pub(super) fn touch_preview(diff: &str) -> Option<String> {
    let trimmed = diff.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut lines = trimmed.lines();
    let mut preview = String::new();
    for (idx, line) in lines.by_ref().take(FILE_TOUCH_PREVIEW_MAX_LINES).enumerate() {
        if idx > 0 {
            preview.push('\n');
        }
        preview.push_str(line);
    }
    let mut truncated = lines.next().is_some();

    if preview.len() > FILE_TOUCH_PREVIEW_MAX_BYTES {
        preview = crate::util::truncate_str(&preview, FILE_TOUCH_PREVIEW_MAX_BYTES)
            .trim_end()
            .to_string();
        truncated = true;
    }

    if truncated {
        preview.push_str("\n…");
    }

    Some(preview)
}

/// Ceiling on the old+new bytes one call may put into a structured diff.
///
/// The client renders these inline, so a call that rewrote a large file keeps
/// its unified text diff and reports no structured copy: 256 KiB is the whole
/// budget for one call's `file_diffs`.
pub(super) const MAX_FILE_DIFF_BYTES: usize = 262_144;

/// Attach the structured per-file changes a tool call made.
///
/// `old` is the text the tool actually read before writing. `None` means the
/// previous content is unknown (a file created now, or one that is not valid
/// UTF-8), which the client renders as a create rather than a fake replacement
/// of an empty file.
pub(super) fn attach_file_diffs(
    output: ToolOutput,
    diffs: Vec<(std::path::PathBuf, Option<String>, String)>,
) -> ToolOutput {
    attach_file_changes(
        output,
        diffs
            .into_iter()
            .map(|(path, old_text, new_text)| FileChange {
                path,
                old_path: None,
                old_text,
                new_text,
                deleted: false,
                created: false,
            })
            .collect(),
    )
}

/// One file a tool call changed, for [`attach_file_changes`].
pub(super) struct FileChange {
    pub path: std::path::PathBuf,
    /// Where the file was before a move or rename.
    pub old_path: Option<std::path::PathBuf>,
    pub old_text: Option<String>,
    pub new_text: String,
    /// The call removed the file; `new_text` is empty.
    pub deleted: bool,
    /// The file did not exist before the call; `old_text` is then empty, not
    /// unknown.
    pub created: bool,
}

/// [`attach_file_diffs`] for changes that can also be a delete, a create or a
/// move. The `deleted`, `created` and `old_path` keys appear only when set, so
/// a plain write keeps the metadata it always had.
pub(super) fn attach_file_changes(mut output: ToolOutput, changes: Vec<FileChange>) -> ToolOutput {
    if changes.is_empty() {
        return output;
    }
    let total_bytes: usize = changes
        .iter()
        .map(|change| change.old_text.as_deref().map_or(0, str::len) + change.new_text.len())
        .sum();
    if total_bytes > MAX_FILE_DIFF_BYTES {
        return output;
    }
    let entries: Vec<serde_json::Value> = changes
        .into_iter()
        .map(|change| {
            let mut entry = serde_json::json!({
                "path": change.path.to_string_lossy(),
                "old_text": change.old_text,
                "new_text": change.new_text,
            });
            if change.deleted {
                entry["deleted"] = serde_json::Value::Bool(true);
            }
            if change.created {
                entry["created"] = serde_json::Value::Bool(true);
            }
            if let Some(old_path) = change.old_path {
                entry["old_path"] = serde_json::Value::String(old_path.to_string_lossy().into_owned());
            }
            entry
        })
        .collect();
    let metadata = output.metadata.get_or_insert_with(|| serde_json::json!({}));
    metadata["file_diffs"] = serde_json::Value::Array(entries);
    output
}

pub(super) fn attach(mut output: ToolOutput, diff: String) -> ToolOutput {
    // Header-only entries identify known no-ops. No entries means unknown,
    // rather than claiming all requested files had no net changes.
    if diff.is_empty() {
        return output;
    }
    output.output.push_str("\n\nFile diff:\n```diff\n");
    output.output.push_str(&diff);
    if !diff.is_empty() && !diff.ends_with('\n') {
        output.output.push('\n');
    }
    output.output.push_str("```\n");
    let metadata = output.metadata.get_or_insert_with(|| serde_json::json!({}));
    metadata["diff"] = serde_json::Value::String(diff);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_unified_diff_keeps_context_and_marks_a_missing_last_newline() {
        let old = "1\n2\n3\n4\n5\n6";
        let new = "1\n2\n3\n4\nfive\n6\n";
        assert_eq!(
            unified("a b.txt", "a b.txt", old, new),
            "--- a/a b.txt\n+++ b/a b.txt\n@@ -2,5 +2,5 @@\n 2\n 3\n 4\n-5\n-6\n\\ No newline at end of file\n+five\n+6\n"
        );
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn authoritative_diffs_cover_successful_tool_mutations() {
        use crate::tool::{Tool, ToolContext, ToolExecutionMode};
        use serde_json::json;
        let _lock = crate::storage::lock_test_env();
        let home = tempfile::tempdir().unwrap();
        struct Home(Option<std::ffi::OsString>);
        impl Drop for Home {
            fn drop(&mut self) {
                if let Some(old) = self.0.take() {
                    crate::env::set_var("HORON_HOME", old);
                } else {
                    crate::env::remove_var("HORON_HOME");
                }
            }
        }
        let _home = Home(std::env::var_os("HORON_HOME"));
        crate::env::set_var("HORON_HOME", home.path());
        let ctx = ToolContext {
            session_id: "file_diff_test".into(),
            message_id: "m".into(),
            tool_call_id: "t".into(),
            working_dir: Some(home.path().into()),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: ToolExecutionMode::Direct,
        };
        let path = home.path().join("file.rs");
        let original: String = (1..=100).map(|n| format!("line {n}\n")).collect();
        std::fs::write(&path, &original).unwrap();
        let edited = super::super::edit::EditTool::new()
            .execute(
                json!({
                    "file_path": "file.rs", "old_string": "ine 40", "new_string": "ong 40"
                }),
                ctx.clone(),
            )
            .await
            .unwrap();
        let after_edit = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            edited.metadata.as_ref().unwrap()["diff"],
            unified("file.rs", "file.rs", &original, &after_edit)
        );
        assert!(edited.output.contains("@@ -37,7 +37,7 @@"));
        assert!(edited.output.contains("40- ine 40"));
        let multi = super::super::edit::EditTool::new()
            .execute(
                json!({
                    "file_path": "file.rs", "edits": [
                        {"old_string":"line 10\n", "new_string":"inserted\nextra\n"},
                        {"old_string":"line 90", "new_string":"tail"}
                    ]
                }),
                ctx.clone(),
            )
            .await
            .unwrap();
        let after_multi = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            multi.metadata.as_ref().unwrap()["diff"],
            unified("file.rs", "file.rs", &after_edit, &after_multi)
        );
        assert!(multi.output.contains("@@ -87,7 +88,7 @@"));
        let repeated = super::super::edit::EditTool::new()
            .execute(
                json!({
                    "file_path":"file.rs", "old_string":"line", "new_string":"row", "replace_all":true
                }),
                ctx.clone(),
            )
            .await
            .unwrap();
        let after_repeat = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            repeated.metadata.as_ref().unwrap()["diff"],
            unified("file.rs", "file.rs", &after_multi, &after_repeat)
        );
        let written = super::super::write::WriteTool::new()
            .execute(
                json!({
                    "file_path":"file.rs", "content":"replacement\n"
                }),
                ctx.clone(),
            )
            .await
            .unwrap();
        assert_eq!(
            written.metadata.as_ref().unwrap()["diff"],
            unified("file.rs", "file.rs", &after_repeat, "replacement\n")
        );
        let patch = super::super::apply_patch::ApplyPatchTool::new().execute(json!({
            "patch_text":"*** Begin Patch\n*** Update File: file.rs\n*** Move to: moved.rs\n@@\n-replacement\n+patched\n*** Add File: created.rs\n+created\n*** End Patch"
        }), ctx.clone()).await.unwrap();
        let diff = patch.metadata.as_ref().unwrap()["diff"].as_str().unwrap();
        assert!(diff.contains("--- a/file.rs\n+++ b/moved.rs\n"), "{diff}");
        assert!(diff.contains("--- /dev/null\n+++ b/created.rs\n"), "{diff}");
        let noop = super::super::edit::EditTool::new()
            .execute(
                json!({
                    "file_path":"moved.rs", "edits":[
                        {"old_string":"patched", "new_string":"temporary"},
                        {"old_string":"temporary", "new_string":"patched"}
                    ]
                }),
                ctx.clone(),
            )
            .await
            .unwrap();
        assert_eq!(
            noop.metadata.as_ref().unwrap()["diff"],
            "--- a/moved.rs\n+++ b/moved.rs\n"
        );
        assert!(noop.output.contains("```diff\n--- a/moved.rs\n+++ b/moved.rs\n```"));
        let failed = super::super::edit::EditTool::new()
            .execute(
                json!({
                    "file_path":"moved.rs", "old_string":"missing", "new_string":"not applied"
                }),
                ctx.clone(),
            )
            .await;
        assert!(failed.is_err());
        // A binary overwrite must not pretend the old file was empty.
        std::fs::write(&path, [0xff]).unwrap();
        let unknown = super::super::write::WriteTool::new()
            .execute(
                json!({
                    "file_path":"file.rs", "content":"text"
                }),
                ctx.clone(),
            )
            .await
            .unwrap();
        assert!(unknown.metadata.is_none());
        assert!(!unknown.output.contains("```diff"));
        std::fs::write(&path, [0xff]).unwrap();
        let mixed = super::super::apply_patch::ApplyPatchTool::new().execute(json!({
            "patch_text":"*** Begin Patch\n*** Add File: file.rs\n+text\n*** Update File: moved.rs\n@@\n-patched\n+patched\n*** End Patch"
        }), ctx.clone()).await.unwrap();
        assert_eq!(
            mixed.metadata.as_ref().unwrap()["diff"],
            "--- a/moved.rs\n+++ b/moved.rs\n"
        );
        std::fs::write(&path, [0xff]).unwrap();
        let all_unknown = super::super::apply_patch::ApplyPatchTool::new()
            .execute(
                json!({
                    "patch_text":"*** Begin Patch\n*** Add File: file.rs\n+text\n*** End Patch"
                }),
                ctx,
            )
            .await
            .unwrap();
        assert!(all_unknown.metadata.is_none());
        assert!(!all_unknown.output.contains("```diff"));
    }
}
