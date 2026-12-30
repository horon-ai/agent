use super::{Tool, ToolContext, ToolOutput};
use crate::bus::{FileOp, FileTouch};
use anyhow::Result;
use async_trait::async_trait;
use horon_agent_edit_safety::FileContent;
use horon_agent_harness_api::SessionEditStats;
use serde::Deserialize;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

/// A `read` hashline listing starts with a header naming the file and its
/// revision: `[path#rev]`.
static HASHLINE_HEADER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*\[[^#\r\n]+#[^ \t\r\n]*\]\s*$").expect("static hashline header pattern"));

/// One hashline listing line: `    1#abcd:text` (or `----` for a cut line).
static HASHLINE_PREFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*\d+#(?:[0-9a-f]{4}|----):").expect("static hashline prefix pattern"));

const FILE_TOUCH_PREVIEW_MAX_LINES: usize = 6;
const FILE_TOUCH_PREVIEW_MAX_BYTES: usize = 240;

/// Changed lines the result's short diff shows.
const SUMMARY_MAX_LINES: usize = 20;

#[path = "write_shebang.rs"]
mod write_shebang;

pub struct WriteTool;

impl WriteTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteInput {
    #[serde(default)]
    intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    file_path: String,
    content: String,
}

#[async_trait]
impl Tool for WriteTool {
    fn name(&self) -> &str {
        "write"
    }

    fn description(&self) -> &str {
        "Write a file."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["file_path", "content"],
            "properties": {
                "intent": super::intent_schema_property(),
                "file_path": {
                    "type": "string",
                    "description": "File path."
                },
                "content": {
                    "type": "string",
                    "description": "File content."
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        super::path_policy::enforce("write", &input, &ctx)?;
        let params: WriteInput = serde_json::from_value(input)?;

        if crate::agent_result_cache::is_agent_url(&params.file_path) {
            return Err(anyhow::anyhow!(
                "`write` does not accept the agent:// scheme: child results are read-only references, not files. Use the read tool to project a field, and write files to a real path."
            ));
        }

        let path = ctx.resolve_path(Path::new(&params.file_path));
        let (content, stripped_prefix_lines) = strip_hashline_prefixes(&params.content);
        let content = content.as_ref();

        let _lock = super::file_lock::lock(&path).await;
        // The editor's unsaved buffer is the text this write replaces, so the
        // diff and stats describe what the user sees, not a stale disk copy. A
        // client that fails costs the diff its fidelity, never the write.
        let (existed, old_content, final_content, wrote_to_client, made_executable, is_symlink) =
            if !super::client_fs::is_active(&ctx) {
                let target = path.clone();
                let display_path = params.file_path.clone();
                let raw_content = content.to_string();
                let local = tokio::task::spawn_blocking(move || -> Result<_> {
                    let (before, is_symlink) = super::file_write::read_with_symlink(&target);
                    let (existed, old_content) = match &before {
                        FileContent::Absent => (false, None),
                        FileContent::Bytes(bytes) => match std::str::from_utf8(bytes) {
                            Ok(text) => (true, Some(text.to_string())),
                            Err(_) => (true, None),
                        },
                        FileContent::Unreadable { .. } => (target.exists(), None),
                    };
                    if existed && let Some(refusal) = super::generated_guard::refusal(&target, &display_path) {
                        return Err(anyhow::anyhow!(refusal));
                    }
                    let cells = super::notebook::written_as_cells(&target, &raw_content, old_content.as_deref())?;
                    let final_content = cells.unwrap_or(raw_content);
                    super::file_write::put_sync(&target, final_content.as_bytes(), &before)?;
                    let change = super::undo::PendingFile {
                        path: target,
                        before,
                        after: FileContent::Bytes(final_content.as_bytes().to_vec()),
                    };
                    Ok((existed, old_content, final_content, change, is_symlink))
                })
                .await
                .map_err(|error| anyhow::anyhow!("writing {} did not finish: {error}", path.display()))??;
                let (existed, old_content, final_content, change, is_symlink) = local;
                super::undo::record(&ctx, vec![change]);
                let made_executable = !existed && write_shebang::make_executable(&path, &final_content).await?;
                (existed, old_content, final_content, false, made_executable, is_symlink)
            } else {
                let mut on_disk = None;
                let mut is_symlink = true;
                let (existed, old_content) = match super::client_fs::read_text(&path, &ctx).await {
                    Ok(super::client_fs::TextRead::Client(text)) => (true, Some(text)),
                    Ok(super::client_fs::TextRead::NotFound) => (false, None),
                    Ok(super::client_fs::TextRead::Local) | Err(_) => {
                        let target = path.clone();
                        let (before, symlink) =
                            tokio::task::spawn_blocking(move || super::file_write::read_with_symlink(&target))
                                .await
                                .unwrap_or_else(|error| {
                                    (
                                        FileContent::Unreadable {
                                            reason: error.to_string(),
                                        },
                                        true,
                                    )
                                });
                        is_symlink = symlink;
                        let seen = match &before {
                            FileContent::Absent => (false, None),
                            FileContent::Bytes(bytes) => match std::str::from_utf8(bytes) {
                                Ok(text) => (true, Some(text.to_string())),
                                Err(_) => (true, None),
                            },
                            FileContent::Unreadable { .. } => (path.exists(), None),
                        };
                        on_disk = Some(before);
                        seen
                    }
                };

                if existed && let Some(refusal) = super::generated_guard::refusal(&path, &params.file_path) {
                    return Err(anyhow::anyhow!(refusal));
                }

                let cells = super::notebook::written_as_cells(&path, content, old_content.as_deref())?;
                let final_content = cells.unwrap_or_else(|| content.to_string());

                let wrote_to_client = super::client_fs::write_text(&path, &final_content, &ctx).await?;
                // Only a local create can change a mode, and only its own: an overwrite
                // keeps the mode the file already had.
                let mut made_executable = false;
                if !wrote_to_client {
                    let change = super::file_write::replace(&path, final_content.as_bytes(), on_disk).await?;
                    super::undo::record(&ctx, vec![change]);
                    made_executable = !existed && write_shebang::make_executable(&path, &final_content).await?;
                }
                (
                    existed,
                    old_content,
                    final_content,
                    wrote_to_client,
                    made_executable,
                    is_symlink,
                )
            };
        let content = final_content.as_str();

        let line_count = content.lines().count();
        let old_text = old_content.as_deref().unwrap_or("");
        let compared = (old_text != content).then(|| super::file_diff::line_diff(old_text, content));
        let mut stats = compared
            .as_ref()
            .map_or_else(SessionEditStats::default, super::file_diff::count_lines);
        stats.approximate = existed && old_content.is_none();
        super::edit_stats::record_counts(&ctx, stats).await;
        let diff = compared
            .as_ref()
            .map_or_else(String::new, |diff| super::file_diff::summary(diff, SUMMARY_MAX_LINES));
        let detail = build_file_touch_preview(&diff);

        // Publish file touch event for swarm coordination
        super::edit_diagnostics::publish(FileTouch {
            session_id: ctx.session_id.clone(),
            path: path.to_path_buf(),
            op: FileOp::Write,
            intent: params.intent.clone().filter(|value| !value.trim().is_empty()),
            summary: Some(if existed {
                format!("overwrote file ({} lines)", line_count)
            } else {
                format!("created new file ({} lines)", line_count)
            }),
            detail,
        });

        let mut body = if existed {
            format!(
                "Updated {} ({} lines){}\n{}",
                params.file_path,
                line_count,
                if diff.is_empty() { "" } else { ":" },
                diff
            )
        } else {
            format!("Created {} ({} lines):\n{}", params.file_path, line_count, diff)
        };
        if stripped_prefix_lines > 0 {
            body.push_str(&format!(
                "\n(Stripped read-output line prefixes from {stripped_prefix_lines} lines before writing.)"
            ));
        }
        if super::notebook::is_unreadable(&path, content) {
            body.push_str(
                "\n(This is not a notebook yet: a new one starts with a cell heading, `# %% [code]` or `# %% [markdown]`.)",
            );
        }
        if made_executable {
            body.push_str("\n(Made the file executable: it starts with a shebang.)");
        }

        // A write that lands on the active config.toml states exactly which
        // settings changed and whether they are live, so neither the agent nor
        // the user has to guess whether the edit took effect. A client-served
        // write changed no file the daemon reads, so it reports nothing.
        if wrote_to_client {
            body.push_str("\n\nWritten through the ACP client's file buffer; the file on disk is unchanged.");
        } else {
            super::config_edit_notice::append_config_edit_notice_checked(
                &mut body,
                &path,
                old_content.as_deref().unwrap_or(""),
                content,
                !is_symlink,
            );
        }
        if let Some(extra) = super::nested_agents::inject_rules_for_path(&path, &ctx) {
            body.push_str(&extra);
        }

        let output = ToolOutput::new(body).with_title(params.file_path.clone());
        // Do not claim an authoritative diff when the old file was unreadable.
        Ok(if !existed || old_content.is_some() {
            let unified = super::file_diff::render_unified(
                if existed { &params.file_path } else { "/dev/null" },
                &params.file_path,
                compared.as_ref(),
            );
            drop(compared);
            super::file_diff::attach_file_diffs(
                super::file_diff::attach(output, unified),
                vec![(path, old_content, content.to_string())],
            )
        } else {
            output
        })
    }
}

/// Removes the line-number prefixes of a `read` hashline listing that was
/// pasted back as file content.
///
/// A model that copies a `read` result into `write` would otherwise write the
/// anchors into the file. Only the fully anchored form is stripped: every
/// non-empty line must carry `N#tag:`, and an optional `[path#rev]` header is
/// dropped first. The plain `N<TAB>` read form is deliberately left alone,
/// because it is indistinguishable from tab-separated data.
///
/// Returns the content to write and how many lines were stripped.
pub(crate) fn strip_hashline_prefixes(content: &str) -> (Cow<'_, str>, usize) {
    // Every listing shows itself in its first line, so ordinary content is
    // recognized without looking at the rest.
    let listed = |line: &str| {
        line.trim_start().starts_with(|c: char| c == '[' || c.is_numeric())
            && (HASHLINE_HEADER_RE.is_match(line) || HASHLINE_PREFIX_RE.is_match(line))
    };
    if !content
        .split('\n')
        .find(|line| !line.trim().is_empty())
        .is_some_and(listed)
    {
        return (Cow::Borrowed(content), 0);
    }

    let lines: Vec<&str> = content.split('\n').collect();
    let header = lines
        .iter()
        .position(|line| !line.trim().is_empty())
        .filter(|&index| HASHLINE_HEADER_RE.is_match(lines[index]));

    let body: Vec<usize> = (0..lines.len())
        .filter(|&index| Some(index) != header && !lines[index].trim().is_empty())
        .collect();
    if body.is_empty() || body.iter().any(|&index| !HASHLINE_PREFIX_RE.is_match(lines[index])) {
        return (Cow::Borrowed(content), 0);
    }

    let mut out = String::with_capacity(content.len());
    let mut stripped = 0usize;
    let mut first = true;
    for (index, line) in lines.iter().enumerate() {
        if Some(index) == header {
            stripped += 1;
            continue;
        }
        if !first {
            out.push('\n');
        }
        first = false;
        match HASHLINE_PREFIX_RE.find(line) {
            Some(prefix) => {
                out.push_str(&line[prefix.end()..]);
                stripped += 1;
            }
            None => out.push_str(line),
        }
    }
    (Cow::Owned(out), stripped)
}

fn build_file_touch_preview(diff: &str) -> Option<String> {
    let trimmed = diff.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut lines = trimmed.lines();
    let mut preview = lines
        .by_ref()
        .take(FILE_TOUCH_PREVIEW_MAX_LINES)
        .collect::<Vec<_>>()
        .join("\n");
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
