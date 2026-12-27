//! Apply a server-computed `WorkspaceEdit` through the file tools' write path.
//!
//! A language server answers in 0-based positions counted in UTF-16 code units,
//! while a file here is a UTF-8 string, so the first job is one conversion.
//! After that the write path is `edit`'s: path policy and the generated-file
//! guard on every file, per-path locks, a byte check against the content the
//! plan was computed from, and one undo unit for the whole call.

use crate::bus::{FileOp, FileTouch};
use anyhow::{Result, anyhow, bail};
use horon_agent_lsp::{FileEdit, TextEdit, WorkspaceEdit};
use std::path::{Path, PathBuf};

/// Most files one server edit may touch.
const MAX_FILES: usize = 200;
/// Most text edits one call may apply, across all files.
const MAX_EDITS: usize = 10_000;

/// One file's content before and after the server's edits.
pub(super) struct PlannedFile {
    pub path: PathBuf,
    /// The path as the caller should read it.
    pub display: String,
    pub edits: usize,
    pub before: String,
    pub after: String,
}

impl PlannedFile {
    fn changed(&self) -> bool {
        self.before != self.after
    }
}

/// Read and transform every file the edit names, without writing anything.
pub(super) async fn plan(edit: &WorkspaceEdit, base: &Path) -> Result<Vec<PlannedFile>> {
    if edit.files.len() > MAX_FILES {
        bail!(
            "the language server's edit touches {} files, more than the {MAX_FILES} this tool applies in one call",
            edit.files.len()
        );
    }
    if edit.edit_count() > MAX_EDITS {
        bail!(
            "the language server's edit has {} text edits, more than the {MAX_EDITS} this tool applies in one call",
            edit.edit_count()
        );
    }
    let mut plans = Vec::with_capacity(edit.files.len());
    for FileEdit { path, edits } in &edit.files {
        let resolved = if path.is_absolute() {
            path.clone()
        } else {
            base.join(path)
        };
        let display = resolved.display().to_string();
        let before = match crate::tool::file_write::read_regular_bytes(&resolved).await {
            Ok(bytes) => String::from_utf8(bytes)
                .map_err(|_| anyhow!("{display} is not UTF-8 text, so the server's edit cannot be applied"))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                bail!("{display} does not exist; the language server's edit cannot be applied")
            }
            Err(error) => return Err(anyhow!("cannot read {display}: {error}")),
        };
        let after = apply_edits(&before, edits, &display)?;
        plans.push(PlannedFile {
            path: resolved,
            display,
            edits: edits.len(),
            before,
            after,
        });
    }
    Ok(plans)
}

/// The content `text` has after `edits`.
///
/// Every range is resolved on the original text and assembled in one forward
/// pass, so an earlier edit cannot shift a later one.
pub(super) fn apply_edits(text: &str, edits: &[TextEdit], display: &str) -> Result<String> {
    if edits.is_empty() {
        return Ok(text.to_string());
    }
    let line_starts = build_line_starts(text);
    let mut ranges = Vec::with_capacity(edits.len());
    for edit in edits {
        let start = char_offset(text, &line_starts, edit.start_line, edit.start_character)
            .ok_or_else(|| stale_range(display, edit.start_line, edit.start_character))?;
        let end = char_offset(text, &line_starts, edit.end_line, edit.end_character)
            .ok_or_else(|| stale_range(display, edit.end_line, edit.end_character))?;
        if start > end {
            bail!(
                "{display}: the server's edit ends before it starts (line {}, character {} to line {}, character {})",
                edit.start_line + 1,
                edit.start_character + 1,
                edit.end_line + 1,
                edit.end_character + 1
            );
        }
        ranges.push((start, end, edit.new_text.as_str()));
    }
    ranges.sort_by_key(|(start, end, _)| (*start, *end));
    for pair in ranges.windows(2) {
        if pair[0].1 > pair[1].0 {
            bail!("{display}: the server's edits overlap, so they cannot be applied");
        }
    }
    let added: usize = ranges.iter().map(|(_, _, new_text)| new_text.len()).sum();
    let removed: usize = ranges.iter().map(|(start, end, _)| end - start).sum();
    let mut out = String::with_capacity(text.len().saturating_sub(removed).saturating_add(added));
    let mut cursor = 0usize;
    for &(start, end, new_text) in &ranges {
        out.push_str(&text[cursor..start]);
        out.push_str(new_text);
        cursor = end;
    }
    out.push_str(&text[cursor..]);
    Ok(out)
}

fn build_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    for (index, &byte) in text.as_bytes().iter().enumerate() {
        if byte == b'\n' {
            starts.push(index + 1);
        }
    }
    starts
}

/// Character offset of a 0-based LSP position, or `None` when it is past the
/// end of the text.
fn char_offset(text: &str, line_starts: &[usize], line: u32, character: u32) -> Option<usize> {
    let Ok(idx) = usize::try_from(line) else {
        return None;
    };
    let start = *line_starts.get(idx)?;
    let end = line_starts.get(idx + 1).map_or(text.len(), |next| next - 1);
    let slice = &text[start..end];
    let mut units = 0u32;
    for (offset, ch) in slice.char_indices() {
        if units == character {
            return Some(start + offset);
        }
        if units > character {
            return None;
        }
        units += u32::from(ch.len_utf16() as u16);
    }
    (units == character).then_some(start + slice.len())
}

fn stale_range(display: &str, line: u32, character: u32) -> anyhow::Error {
    anyhow!(
        "{display}: the server's edit points at line {}, character {}, which is past the end of the file; the file changed since the edit was computed",
        line + 1,
        character + 1
    )
}

/// Write every planned file as one mutation unit.
///
/// Nothing is written unless every file still holds the content the plan was
/// computed from.
pub(super) async fn commit(
    ctx: &crate::tool::ToolContext,
    primary: Option<&Path>,
    plans: &[PlannedFile],
) -> Result<String> {
    let mut body = String::new();
    let primary_canonical = primary.map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()));
    for plan in plans {
        crate::tool::path_policy::enforce_path("edit", &plan.path, ctx)?;
        let plan_canonical = std::fs::canonicalize(&plan.path).unwrap_or_else(|_| plan.path.clone());
        let is_primary = primary_canonical
            .as_ref()
            .is_some_and(|expected| expected == &plan_canonical);
        if !is_primary
            && let Some(pattern) = crate::approval_grants::restricted_path_match(&plan.path, ctx.working_dir.as_deref())
        {
            return Err(crate::tool::ToolRejected(format!(
                "{}: refused because this workspace edit touches a [tools] restricted_paths entry ({pattern})",
                plan.display
            ))
            .into());
        }
        if let Some(refusal) = crate::tool::generated_guard::refusal(&plan.path, &plan.display) {
            bail!(refusal);
        }
    }
    let _locks = crate::tool::file_lock::lock_all(plans.iter().map(|plan| plan.path.clone())).await;
    for plan in plans {
        let current = crate::tool::file_write::read_regular_bytes(&plan.path)
            .await
            .map_err(|error| {
                anyhow!(
                    "{} changed since the language server computed the edit: {error}",
                    plan.display
                )
            })?;
        if current != plan.before.as_bytes() {
            bail!(
                "{} changed since the language server computed the edit; nothing was written",
                plan.display
            );
        }
    }

    // Records what was written also when a later file fails.
    let mut journal = crate::tool::undo::Journal::begin(ctx);
    for plan in plans {
        journal.wrote(crate::tool::file_write::replace(&plan.path, plan.after.as_bytes(), None).await?);
        crate::tool::edit_stats::record(ctx, &plan.before, &plan.after, false).await;
        let diff = crate::tool::file_diff::unified(&plan.display, &plan.display, &plan.before, &plan.after);
        let summary = format!(
            "applied {} server edit{}",
            plan.edits,
            if plan.edits == 1 { "" } else { "s" }
        );
        crate::tool::edit_diagnostics::publish(FileTouch {
            session_id: ctx.session_id.clone(),
            path: plan.path.clone(),
            op: FileOp::Edit,
            intent: None,
            summary: Some(summary),
            detail: build_preview(&diff),
        });
    }

    for plan in plans {
        body.push_str(&format!(
            "{}: {} edit{}\n",
            plan.display,
            plan.edits,
            if plan.edits == 1 { "" } else { "s" }
        ));
    }
    Ok(body)
}

/// Render the plan of a dry run, one line per file.
pub(super) fn render_plan(plans: &[PlannedFile], intro: &str) -> String {
    if plans.iter().all(|plan| !plan.changed()) {
        return format!("{intro}\nNo changes: the server's edit reproduces the current content.");
    }
    let mut body = format!("{intro}\n");
    for plan in plans {
        body.push_str(&format!(
            "  {}: {} edit{}\n",
            plan.display,
            plan.edits,
            if plan.edits == 1 { "" } else { "s" }
        ));
    }
    body
}

fn build_preview(diff: &str) -> Option<String> {
    if diff.trim().is_empty() {
        return None;
    }
    let preview: Vec<&str> = diff.lines().take(6).collect();
    Some(preview.join("\n"))
}

/// Attach the per-file diff summary to the tool output.
pub(super) fn attach(output: crate::tool::ToolOutput, plans: &[PlannedFile]) -> crate::tool::ToolOutput {
    let changes = plans
        .iter()
        .map(|plan| crate::tool::file_diff::FileChange {
            path: plan.path.clone(),
            old_path: None,
            old_text: Some(plan.before.clone()),
            new_text: plan.after.clone(),
            deleted: false,
            created: false,
        })
        .collect();
    crate::tool::file_diff::attach_file_changes(output, changes)
}

/// True when the write path would refuse nothing about these paths.
pub(super) fn any_change(plans: &[PlannedFile]) -> bool {
    plans.iter().any(PlannedFile::changed)
}

#[cfg(test)]
#[path = "lsp_edit_tests.rs"]
mod tests;
