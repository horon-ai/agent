use super::{Tool, ToolContext, ToolOutput, ToolVerdict};
use crate::bus::{FileOp, FileTouch};
use anyhow::Result;
use async_trait::async_trait;
use horon_agent_core::names;
use serde::Deserialize;
use serde_json::{Value, json};
use similar::ChangeTag;
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub struct ApplyPatchTool;

impl ApplyPatchTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplyPatchInput {
    #[serde(default)]
    intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    patch_text: String,
}

#[derive(Debug, Clone)]
struct UpdateFileChunk {
    change_context: Option<String>,
    old_lines: Vec<String>,
    new_lines: Vec<String>,
    is_end_of_file: bool,
}

#[derive(Debug)]
#[expect(
    clippy::enum_variant_names,
    reason = "patch variants intentionally mirror unified diff file-level operations for readability"
)]
enum PatchHunk {
    AddFile {
        path: String,
        contents: String,
    },
    DeleteFile {
        path: String,
    },
    UpdateFile {
        path: String,
        move_to: Option<String>,
        chunks: Vec<UpdateFileChunk>,
    },
}

/// A unified diff has `---`/`+++` file headers, or a git header alone when a
/// file has no hunks, and no Codex patch envelope.
fn is_unified_diff(text: &str) -> bool {
    if text.lines().any(|line| line.trim() == "*** Begin Patch") {
        return false;
    }
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if line.starts_with("diff --git ") {
            return true;
        }
        if line.starts_with("--- ") {
            return lines.next().is_some_and(|next| next.starts_with("+++ "));
        }
    }
    false
}

#[async_trait]
impl Tool for ApplyPatchTool {
    fn name(&self) -> &str {
        "apply_patch"
    }

    fn description(&self) -> &str {
        "Apply a multi-file patch (Codex *** Begin Patch or unified diff)."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["patch_text"],
            "properties": {
                "intent": super::intent_schema_property(),
                "patch_text": {
                    "type": "string",
                    "description": "Patch text."
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        super::path_policy::enforce("apply_patch", &input, &ctx)?;
        let params: ApplyPatchInput = serde_json::from_value(input)?;
        // `patch` merged into this tool. Plain unified diffs (---/+++) are
        // routed to the unified-diff applier so either format works here.
        if is_unified_diff(&params.patch_text) {
            return super::patch::PatchTool::new()
                .execute(json!({ "patch_text": params.patch_text }), ctx)
                .await;
        }
        let hunks = parse_apply_patch(&params.patch_text)?;

        // A generated file is regenerated from its source, so editing,
        // overwriting, or deleting one loses the change. Refuse the whole patch
        // before anything is written; `apply_patch` is atomic anyway.
        for hunk in &hunks {
            let paths: Vec<(&str, bool)> = match hunk {
                PatchHunk::UpdateFile { path, move_to, .. } => std::iter::once((path.as_str(), false))
                    .chain(move_to.as_deref().map(|dest| (dest, false)))
                    .collect(),
                PatchHunk::DeleteFile { path } => vec![(path.as_str(), false)],
                PatchHunk::AddFile { path, .. } => vec![(path.as_str(), true)],
            };
            for (path, only_if_existing) in paths {
                let resolved = ctx.resolve_path(Path::new(path));
                if only_if_existing && !resolved.exists() {
                    continue;
                }
                if let Some(refusal) = super::generated_guard::refusal(&resolved, path) {
                    anyhow::bail!(refusal);
                }
            }
        }

        // A patch can reach config.toml through any hunk kind (add, update,
        // move), so watch the file across the whole invocation rather than
        // threading before/after content through each branch.
        let config_watch = super::config_edit_notice::ConfigEditWatch::begin();

        // Capture whole-file states, including move destinations and AddFile
        // overwrites. Diff the final state so repeated hunks share one coordinate
        // system and failed operations cannot produce a speculative preview.
        let _locks = super::file_lock::lock_all(hunks.iter().flat_map(|hunk| {
            let (path, destination) = match hunk {
                PatchHunk::AddFile { path, .. } | PatchHunk::DeleteFile { path } => (path, None),
                PatchHunk::UpdateFile { path, move_to, .. } => (path, move_to.as_ref()),
            };
            std::iter::once(path)
                .chain(destination)
                .map(|path| ctx.resolve_path(Path::new(path)))
                .collect::<Vec<_>>()
        }))
        .await;
        let mut live: HashMap<PathBuf, FileEntry> = HashMap::new();
        let mut path_touches: HashMap<PathBuf, usize> = HashMap::new();
        let mut before = std::collections::BTreeMap::new();
        for hunk in &hunks {
            let (path, destination) = match hunk {
                PatchHunk::AddFile { path, .. } | PatchHunk::DeleteFile { path } => (path, None),
                PatchHunk::UpdateFile { path, move_to, .. } => (path, move_to.as_ref()),
            };
            for path in std::iter::once(path).chain(destination) {
                let resolved = ctx.resolve_path(Path::new(path));
                *path_touches.entry(resolved.clone()).or_insert(0) += 1;
                if !live.contains_key(&resolved) {
                    live.insert(resolved.clone(), capture_entry(&resolved, &ctx).await);
                }
                if !before.contains_key(path) {
                    before.insert(
                        path.clone(),
                        live.get(&resolved).and_then(|entry| entry.snapshot.clone()),
                    );
                }
            }
        }

        // Every update is computed and every delete checked before the first
        // write, against the content earlier hunks of this patch leave behind:
        // a patch lands whole or leaves every file as it was, so a later hunk
        // that does not apply can never strand an earlier file half-changed.
        let mut planned: HashMap<PathBuf, Option<String>> = HashMap::new();
        let mut computed: Vec<Option<(String, String)>> = Vec::with_capacity(hunks.len());
        let mut failures = Vec::new();
        let non_regular_local_destination =
            |resolved: &Path, planned: &HashMap<PathBuf, Option<String>>| -> Option<&'static str> {
                if live.get(resolved).is_some_and(|entry| entry.uses_client) {
                    return None;
                }
                super::patch::non_regular_local_destination(resolved, |p| matches!(planned.get(p), Some(None)))
            };

        for hunk in &hunks {
            match hunk {
                PatchHunk::AddFile { path, contents } => {
                    let resolved = ctx.resolve_path(Path::new(path));
                    if let Some(reason) = non_regular_local_destination(&resolved, &planned) {
                        failures.push(format!("✗ {path}: {reason}"));
                    } else {
                        planned.insert(resolved, Some(contents.clone()));
                    }
                    computed.push(None);
                }
                PatchHunk::DeleteFile { path } => {
                    let resolved = ctx.resolve_path(Path::new(path));
                    if let Some(refusal) = super::path_policy::catastrophic_delete_refusal(&resolved, path, &ctx) {
                        failures.push(refusal);
                    } else if !planned_exists(&planned, &live, &resolved) {
                        failures.push(format!("✗ {path}: file does not exist"));
                    } else if !matches!(planned.get(&resolved), Some(Some(_)))
                        && std::fs::symlink_metadata(&resolved).is_ok_and(|meta| meta.is_dir())
                    {
                        failures.push(format!("✗ {path}: cannot delete directory"));
                    } else {
                        planned.insert(resolved, None);
                    }
                    computed.push(None);
                }
                PatchHunk::UpdateFile { path, move_to, chunks } => {
                    let resolved = ctx.resolve_path(Path::new(path));
                    let original = match planned.get(&resolved) {
                        Some(Some(text)) => Ok(text.clone()),
                        Some(None) => Err(super::client_fs::missing_file_error()),
                        None => match live.get(&resolved) {
                            Some(entry) => entry.read_for_update(),
                            None => Err(super::client_fs::missing_file_error()),
                        },
                    };
                    match original.and_then(|old| compute_update(&old, &resolved, chunks).map(|new| (old, new))) {
                        Ok((old, new)) => match move_to {
                            Some(dest) => {
                                let dest_resolved = ctx.resolve_path(Path::new(dest));
                                if same_local_target(&resolved, &dest_resolved) {
                                    planned.insert(resolved, Some(new.clone()));
                                    computed.push(Some((old, new)));
                                } else if let Some(reason) = non_regular_local_destination(&dest_resolved, &planned) {
                                    failures.push(format!("✗ {dest}: {reason}"));
                                    computed.push(None);
                                } else {
                                    planned.insert(resolved, None);
                                    planned.insert(dest_resolved, Some(new.clone()));
                                    computed.push(Some((old, new)));
                                }
                            }
                            None => {
                                planned.insert(resolved, Some(new.clone()));
                                computed.push(Some((old, new)));
                            }
                        },
                        Err(error) => {
                            failures.push(format!("✗ {path}: {error}"));
                            computed.push(None);
                        }
                    }
                }
            }
        }
        if !failures.is_empty() {
            let mut body = failures.join("\n");
            body.push_str("\n\nNo files changed: the patch failed preflight.");
            return Ok(ToolOutput::new(body).with_verdict(ToolVerdict::Failed));
        }

        let mut used_client_fs = live.values().any(|entry| entry.uses_client);
        let mut needs_disk_reread = false;
        let mut cached_unified: HashMap<String, String> = HashMap::new();
        let mut cached_move_unified: HashMap<(String, String), String> = HashMap::new();
        let mut results = Vec::new();
        let mut touched_paths = Vec::new();
        let mut journal = super::undo::Journal::begin(&ctx);

        for (index, hunk) in hunks.iter().enumerate() {
            match hunk {
                PatchHunk::AddFile { path, contents } => {
                    let resolved = ctx.resolve_path(Path::new(path));
                    let single_touch = path_touches.get(&resolved) == Some(&1);
                    let existed = live.get(&resolved).map_or_else(|| resolved.exists(), |s| s.existed);
                    let old = live
                        .get(&resolved)
                        .and_then(|s| s.snapshot.as_ref())
                        .and_then(|(exists, text)| (*exists).then(|| text.clone()));
                    let wrote_to_client = super::client_fs::write_text(&resolved, contents, &ctx).await?;
                    if wrote_to_client {
                        used_client_fs = true;
                    } else {
                        let before = undo_before_for_local(&live, &resolved).await;
                        journal.wrote(super::file_write::replace(&resolved, contents.as_bytes(), Some(before)).await?);
                    }
                    live.insert(resolved.clone(), FileEntry::written(contents.clone(), wrote_to_client));
                    if !existed {
                        let (u_diff, stats) = super::file_diff::unified_with_stats("/dev/null", path, "", contents);
                        super::edit_stats::record_counts(&ctx, stats).await;
                        if single_touch {
                            cached_unified.insert(path.clone(), u_diff);
                        }
                    } else if let Some(old_text) = &old {
                        let (u_diff, stats) = super::file_diff::unified_with_stats(path, path, old_text, contents);
                        super::edit_stats::record_counts(&ctx, stats).await;
                        if single_touch {
                            cached_unified.insert(path.clone(), u_diff);
                        }
                    } else {
                        super::edit_stats::record_counts(&ctx, super::edit_stats::changed_lines("", contents, true))
                            .await;
                    }
                    let verb = if existed {
                        "replaced the existing file"
                    } else {
                        "created"
                    };
                    let diff = generate_diff_summary(old.as_deref().unwrap_or(""), contents);
                    publish_file_touch(&ctx, &resolved, path, verb, &diff, params.intent.as_deref());
                    touched_paths.push(path.clone());
                    results.push(format_hunk_result(path, verb, &diff));
                }
                PatchHunk::DeleteFile { path } => {
                    let resolved = ctx.resolve_path(Path::new(path));
                    let single_touch = path_touches.get(&resolved) == Some(&1);
                    if let Some(refusal) = super::path_policy::catastrophic_delete_refusal(&resolved, path, &ctx) {
                        results.push(refusal);
                        continue;
                    }
                    let old = match live.get(&resolved).and_then(|s| s.local_disk_utf8.as_ref()) {
                        Some(Some(text)) => Some(text.clone()),
                        Some(None) => Some(String::new()),
                        None => super::file_write::read_regular_text(&resolved).await.ok(),
                    };
                    let old_contents = old.as_deref().unwrap_or("");
                    let before_undo = undo_before_for_local(&live, &resolved).await;
                    if tokio::fs::remove_file(&resolved).await.is_ok() {
                        journal.wrote(super::undo::PendingFile {
                            path: resolved.clone(),
                            before: before_undo,
                            after: super::undo::ABSENT,
                        });
                        live.insert(resolved.clone(), FileEntry::deleted());
                        if let Some(old_text) = &old {
                            let (u_diff, stats) = super::file_diff::unified_with_stats(path, "/dev/null", old_text, "");
                            super::edit_stats::record_counts(&ctx, stats).await;
                            if single_touch {
                                cached_unified.insert(path.clone(), u_diff);
                            }
                        } else {
                            super::edit_stats::record_counts(&ctx, super::edit_stats::changed_lines("", "", true))
                                .await;
                        }
                        let diff = generate_diff_summary(old_contents, "");
                        publish_file_touch(&ctx, &resolved, path, "deleted", &diff, params.intent.as_deref());
                        touched_paths.push(path.clone());
                        results.push(format_hunk_result(path, "deleted", &diff));
                    } else {
                        results.push(format!("✗ {}: failed to delete", path));
                    }
                }
                PatchHunk::UpdateFile { path, move_to, chunks } => {
                    let resolved = ctx.resolve_path(Path::new(path));
                    let single_touch = path_touches.get(&resolved) == Some(&1);
                    let (old_contents, new_contents) = computed[index]
                        .take()
                        .ok_or_else(|| anyhow::anyhow!("the preflight computed no content for this update"))?;
                    let diff = generate_diff_summary(&old_contents, &new_contents);
                    if let Some(dest) = move_to
                        && !same_local_target(&resolved, &ctx.resolve_path(Path::new(dest)))
                    {
                        let dest_resolved = ctx.resolve_path(Path::new(dest));
                        let dest_existed = live
                            .get(&dest_resolved)
                            .map_or_else(|| dest_resolved.exists(), |s| s.existed);
                        let dest_old = match live.get(&dest_resolved).and_then(|s| s.local_disk_utf8.as_ref()) {
                            Some(opt) => opt.clone(),
                            None if !dest_existed => None,
                            None => super::file_write::read_regular_text(&dest_resolved).await.ok(),
                        };
                        let dest_before = undo_before_for_local(&live, &dest_resolved).await;
                        let source_before = undo_before_for_local(&live, &resolved).await;
                        journal.wrote(
                            super::file_write::replace(&dest_resolved, new_contents.as_bytes(), Some(dest_before))
                                .await?,
                        );
                        let source_removed = tokio::fs::remove_file(&resolved).await.is_ok();
                        if source_removed {
                            journal.wrote(super::undo::PendingFile {
                                path: resolved.clone(),
                                before: source_before,
                                after: super::undo::ABSENT,
                            });
                            live.insert(resolved.clone(), FileEntry::deleted());
                        } else {
                            needs_disk_reread = true;
                        }
                        live.insert(dest_resolved.clone(), FileEntry::written(new_contents.clone(), false));
                        if source_removed {
                            if !dest_existed && single_touch && path_touches.get(&dest_resolved) == Some(&1) {
                                let (u_diff, stats) =
                                    super::file_diff::unified_with_stats(path, dest, &old_contents, &new_contents);
                                super::edit_stats::record_counts(&ctx, stats).await;
                                cached_move_unified.insert((path.clone(), dest.clone()), u_diff);
                            } else {
                                super::edit_stats::record_counts(
                                    &ctx,
                                    super::edit_stats::changed_lines(&old_contents, &new_contents, false),
                                )
                                .await;
                                if dest_existed {
                                    super::edit_stats::record_counts(
                                        &ctx,
                                        super::edit_stats::changed_lines(
                                            dest_old.as_deref().unwrap_or(""),
                                            "",
                                            dest_old.is_none(),
                                        ),
                                    )
                                    .await;
                                }
                            }
                        } else {
                            super::edit_stats::record_counts(
                                &ctx,
                                super::edit_stats::changed_lines(
                                    dest_old.as_deref().unwrap_or(""),
                                    &new_contents,
                                    dest_existed && dest_old.is_none(),
                                ),
                            )
                            .await;
                        }
                        publish_file_touch(&ctx, &resolved, path, "modified", &diff, params.intent.as_deref());
                        publish_file_touch(&ctx, &dest_resolved, dest, "modified", &diff, params.intent.as_deref());
                        touched_paths.push(path.clone());
                        touched_paths.push(dest.clone());
                        let label = format!("modified ({} hunks), moved to {}", chunks.len(), dest);
                        results.push(format_hunk_result(path, &label, &diff));
                    } else {
                        let wrote_to_client = super::client_fs::write_text(&resolved, &new_contents, &ctx).await?;
                        if wrote_to_client {
                            used_client_fs = true;
                        } else {
                            let before = undo_before_for_local(&live, &resolved).await;
                            journal.wrote(
                                super::file_write::replace(&resolved, new_contents.as_bytes(), Some(before)).await?,
                            );
                        }
                        live.insert(
                            resolved.clone(),
                            FileEntry::written(new_contents.clone(), wrote_to_client),
                        );
                        let (u_diff, stats) =
                            super::file_diff::unified_with_stats(path, path, &old_contents, &new_contents);
                        super::edit_stats::record_counts(&ctx, stats).await;
                        if single_touch {
                            cached_unified.insert(path.clone(), u_diff);
                        }
                        publish_file_touch(&ctx, &resolved, path, "modified", &diff, params.intent.as_deref());
                        touched_paths.push(path.clone());
                        let label = format!("modified ({} hunks)", chunks.len());
                        results.push(format_hunk_result(path, &label, &diff));
                    }
                }
            }
        }

        let failed = results.iter().any(|result| result.starts_with('✗'));
        if results.is_empty() {
            Ok(ToolOutput::new("No changes applied"))
        } else {
            let mut body = results.join("\n");
            config_watch.finish(&mut body);
            // A patch touches several files; each still-existing one whose
            // globs match a rulebook rule carries that rule once.
            let mut rule_checked = std::collections::BTreeSet::new();
            for path in &touched_paths {
                if !rule_checked.insert(path.as_str()) {
                    continue;
                }
                let resolved = ctx.resolve_path(Path::new(path));
                if resolved.is_file()
                    && let Some(extra) = super::nested_agents::inject_rules_for_path(&resolved, &ctx)
                {
                    body.push_str(&extra);
                }
            }
            let mut unified = String::new();
            let mut structured: Vec<super::file_diff::FileChange> = Vec::new();
            let can_use_live = !failed && !used_client_fs && !needs_disk_reread;
            let mut after = std::collections::BTreeMap::new();
            if can_use_live {
                for path in before.keys() {
                    let resolved = ctx.resolve_path(Path::new(path));
                    after.insert(
                        path.clone(),
                        live.get(&resolved).and_then(|state| state.snapshot.clone()),
                    );
                }
            } else {
                for path in before.keys() {
                    after.insert(
                        path.clone(),
                        super::client_fs::text_snapshot(&ctx.resolve_path(Path::new(path)), &ctx).await,
                    );
                }
            }
            let mut combined = std::collections::BTreeSet::new();
            // A simple successful move to a new path can retain the source's
            // coordinates. For overwrites or move chains, keep net per-path
            // diffs instead of hiding destination text that was overwritten.
            for hunk in &hunks {
                if let PatchHunk::UpdateFile {
                    path,
                    move_to: Some(dest),
                    ..
                } = hunk
                    && let (
                        Some(Some((true, old))),
                        Some(Some((false, _))),
                        Some(Some((false, _))),
                        Some(Some((true, new))),
                    ) = (before.get(path), before.get(dest), after.get(path), after.get(dest))
                    && !combined.contains(path)
                    && !combined.contains(dest)
                {
                    let rendered = if can_use_live {
                        cached_move_unified
                            .remove(&(path.clone(), dest.clone()))
                            .unwrap_or_else(|| super::file_diff::unified(path, dest, old, new))
                    } else {
                        super::file_diff::unified(path, dest, old, new)
                    };
                    unified.push_str(&rendered);
                    combined.insert(path.clone());
                    combined.insert(dest.clone());
                    structured.push(super::file_diff::FileChange {
                        path: ctx.resolve_path(Path::new(dest)),
                        old_path: Some(ctx.resolve_path(Path::new(path))),
                        old_text: Some(old.clone()),
                        new_text: new.clone(),
                        deleted: false,
                        created: false,
                    });
                }
            }
            for (path, old) in before {
                if combined.contains(&path) {
                    continue;
                }
                if let (Some((old_exists, old)), Some(Some((new_exists, new)))) = (old, after.remove(&path)) {
                    let rendered = if can_use_live {
                        cached_unified.remove(&path).unwrap_or_else(|| {
                            super::file_diff::unified(
                                if old_exists || !new_exists { &path } else { "/dev/null" },
                                if new_exists || !old_exists { &path } else { "/dev/null" },
                                &old,
                                &new,
                            )
                        })
                    } else {
                        super::file_diff::unified(
                            if old_exists || !new_exists { &path } else { "/dev/null" },
                            if new_exists || !old_exists { &path } else { "/dev/null" },
                            &old,
                            &new,
                        )
                    };
                    unified.push_str(&rendered);
                    structured.push(super::file_diff::FileChange {
                        path: ctx.resolve_path(Path::new(&path)),
                        old_path: None,
                        old_text: Some(old),
                        new_text: new,
                        deleted: old_exists && !new_exists,
                        created: !old_exists && new_exists,
                    });
                }
            }
            let output = super::file_diff::attach_file_changes(
                super::file_diff::attach(ToolOutput::new(body), unified),
                structured,
            );
            // A write that failed after the preflight passed (an I/O error)
            // leaves the files listed above it written: the call says so.
            let output = if failed {
                output.with_verdict(ToolVerdict::Failed)
            } else {
                output
            };
            if touched_paths.len() == 1 {
                Ok(output.with_title(touched_paths[0].clone()))
            } else {
                Ok(output.with_title(format!("{} files", touched_paths.len())))
            }
        }
    }
}

fn publish_file_touch(
    ctx: &ToolContext,
    resolved: &Path,
    display_path: &str,
    verb: &str,
    diff: &str,
    intent: Option<&str>,
) {
    let detail = super::file_diff::touch_preview(diff);
    super::edit_diagnostics::publish(FileTouch {
        session_id: ctx.session_id.clone(),
        path: resolved.to_path_buf(),
        op: FileOp::Edit,
        intent: intent
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string),
        summary: Some(format!("{} via apply_patch", verb)),
        detail,
    });
    let _ = display_path;
}

fn format_hunk_result(path: &str, verb: &str, diff: &str) -> String {
    if diff.is_empty() {
        format!("✓ {path}: {verb}")
    } else {
        format!("✓ {path}: {verb}\n{diff}")
    }
}

struct FileEntry {
    snapshot: Option<(bool, String)>,
    existed: bool,
    local_disk_utf8: Option<Option<String>>,
    read_error: Option<String>,
    uses_client: bool,
}

impl FileEntry {
    fn written(text: String, wrote_to_client: bool) -> Self {
        let local_disk_utf8 = (!wrote_to_client).then(|| Some(text.clone()));
        Self {
            snapshot: Some((true, text)),
            existed: true,
            local_disk_utf8,
            read_error: None,
            uses_client: wrote_to_client,
        }
    }

    fn deleted() -> Self {
        Self {
            snapshot: Some((false, String::new())),
            existed: false,
            local_disk_utf8: Some(None),
            read_error: None,
            uses_client: false,
        }
    }

    fn read_for_update(&self) -> Result<String> {
        if let Some(error) = &self.read_error {
            return Err(anyhow::anyhow!("{error}"));
        }
        match &self.snapshot {
            Some((true, text)) => Ok(text.clone()),
            _ => Err(super::client_fs::missing_file_error()),
        }
    }
}

async fn capture_entry(resolved: &Path, ctx: &ToolContext) -> FileEntry {
    match super::client_fs::read_text(resolved, ctx).await {
        Ok(super::client_fs::TextRead::Client(text)) => FileEntry {
            snapshot: Some((true, text)),
            existed: true,
            local_disk_utf8: None,
            read_error: None,
            uses_client: true,
        },
        Ok(super::client_fs::TextRead::NotFound) => FileEntry {
            snapshot: Some((false, String::new())),
            existed: false,
            local_disk_utf8: None,
            read_error: None,
            uses_client: true,
        },
        Ok(super::client_fs::TextRead::Local) => match super::file_write::read_regular_text(resolved).await {
            Ok(text) => FileEntry {
                snapshot: Some((true, text.clone())),
                existed: true,
                local_disk_utf8: Some(Some(text)),
                read_error: None,
                uses_client: false,
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => FileEntry::deleted(),
            Err(err) => FileEntry {
                snapshot: None,
                existed: resolved.exists(),
                local_disk_utf8: None,
                read_error: Some(err.to_string()),
                uses_client: false,
            },
        },
        Err(err) => {
            let fallback = super::file_diff::snapshot(resolved).await;
            FileEntry {
                existed: fallback
                    .as_ref()
                    .map_or_else(|| resolved.exists(), |(exists, _)| *exists),
                snapshot: fallback,
                local_disk_utf8: None,
                read_error: Some(err.to_string()),
                uses_client: true,
            }
        }
    }
}

async fn undo_before_for_local(
    live: &HashMap<PathBuf, FileEntry>,
    path: &Path,
) -> horon_agent_edit_safety::FileContent {
    match live.get(path).and_then(|state| state.local_disk_utf8.as_ref()) {
        Some(Some(text)) => super::undo::bytes(text.as_bytes()),
        Some(None) => super::undo::ABSENT,
        None => super::undo::capture(path).await,
    }
}

fn same_local_target(a: &Path, b: &Path) -> bool {
    a == b || super::patch::identity_path(a) == super::patch::identity_path(b)
}

/// Whether `path` exists once the hunks planned so far have run.
fn planned_exists(planned: &HashMap<PathBuf, Option<String>>, live: &HashMap<PathBuf, FileEntry>, path: &Path) -> bool {
    match planned.get(path) {
        Some(content) => content.is_some(),
        None => match live.get(path) {
            Some(entry) if !entry.uses_client => entry.existed,
            _ => path.exists(),
        },
    }
}

/// The text after `chunks`, keeping the file's own line endings and its final
/// newline, or the lack of one.
///
/// The patch carries its lines without carriage returns. A uniformly CRLF file
/// is matched and rebuilt with CRLF; in a file with mixed endings the lines the
/// patch did not change keep their exact bytes, and the lines it adds use LF.
/// A byte order mark stays in place without the patch naming it.
fn compute_update(original: &str, path: &Path, chunks: &[UpdateFileChunk]) -> Result<String> {
    let (mark, original) = super::file_write::split_byte_order_mark(original);
    let ends_with_newline = original.ends_with('\n');
    let mut lines: Vec<&str> = original.split('\n').collect();
    let newlines = lines.len() - 1;
    let mut crlf_count = 0usize;
    let mut any_trailing_cr = false;
    for (idx, line) in lines.iter().enumerate() {
        if line.ends_with('\r') {
            any_trailing_cr = true;
            if idx < newlines {
                crlf_count += 1;
            }
        }
    }
    let crlf = newlines > 0 && crlf_count == newlines;
    if lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    if crlf {
        for line in &mut lines {
            *line = line.strip_suffix('\r').unwrap_or(line);
        }
    }
    let mixed_eol = !crlf && any_trailing_cr;

    let replacements = compute_replacements(&lines, path, chunks)?;
    let new_lines = apply_replacements(&lines, &replacements, mixed_eol);

    let separator = if crlf { "\r\n" } else { "\n" };
    // An empty file gains a final newline with its first lines, as a unified
    // patch does; any other file keeps whether it ended with one.
    let trailing = !new_lines.is_empty() && (ends_with_newline || original.is_empty());
    let body_bytes: usize = new_lines.iter().map(|line| line.len()).sum();
    let sep_count = new_lines.len().saturating_sub(1) + usize::from(trailing);
    let mut text = String::with_capacity(mark.len() + body_bytes + sep_count * separator.len());
    if !new_lines.is_empty() {
        text.push_str(mark);
    }
    for (idx, line) in new_lines.iter().enumerate() {
        if idx > 0 {
            text.push_str(separator);
        }
        text.push_str(line);
    }
    if trailing {
        text.push_str(separator);
    }
    Ok(text)
}

/// Generate a compact diff with line numbers (max 30 lines).
fn generate_diff_summary(old: &str, new: &str) -> String {
    let diff = super::file_diff::line_diff(old, new);
    let mut output = String::new();
    let mut line_count = 0;
    const MAX_LINES: usize = 30;

    let mut old_line = 1usize;
    let mut new_line = 1usize;

    for change in diff.iter_all_changes() {
        if line_count >= MAX_LINES {
            output.push_str("... (diff truncated)\n");
            break;
        }

        let content = change.value().trim_end_matches('\n');
        let (prefix, line_num) = match change.tag() {
            ChangeTag::Delete => {
                let num = old_line;
                old_line += 1;
                if content.trim().is_empty() {
                    continue;
                }
                ("-", num)
            }
            ChangeTag::Insert => {
                let num = new_line;
                new_line += 1;
                if content.trim().is_empty() {
                    continue;
                }
                ("+", num)
            }
            ChangeTag::Equal => {
                old_line += 1;
                new_line += 1;
                continue;
            }
        };

        output.push_str(&format!("{}{} {}\n", line_num, prefix, content));
        line_count += 1;
    }

    output.trim_end().to_string()
}

fn compute_replacements<'a>(
    original_lines: &[&str],
    path: &Path,
    chunks: &'a [UpdateFileChunk],
) -> Result<Vec<(usize, usize, &'a [String])>> {
    let mut replacements: Vec<(usize, usize, &'a [String])> = Vec::new();
    let mut line_index: usize = 0;

    for chunk in chunks {
        if let Some(ctx_line) = &chunk.change_context {
            // The anchor only says where to start looking and is never written,
            // so its indentation may differ.
            let rest = &original_lines[line_index..];
            let anchor = rest
                .iter()
                .position(|line| line.trim_end() == ctx_line)
                .or_else(|| rest.iter().position(|line| line.trim() == ctx_line.trim()))
                .or_else(|| {
                    let wanted = names::composed(ctx_line.trim());
                    rest.iter().position(|line| names::composed(line.trim()) == wanted)
                });
            if let Some(offset) = anchor {
                line_index += offset + 1;
            } else {
                anyhow::bail!("Failed to find context '{}' in {}", ctx_line, path.display());
            }
        }

        if chunk.old_lines.is_empty() {
            let insertion_idx = if original_lines.last().is_some_and(|line| line.is_empty()) {
                original_lines.len() - 1
            } else {
                original_lines.len()
            };
            replacements.push((insertion_idx, 0, &chunk.new_lines));
            continue;
        }

        let mut pattern: &[String] = &chunk.old_lines;
        let mut found = seek_sequence(original_lines, pattern, line_index, chunk.is_end_of_file);

        let mut new_slice: &'a [String] = &chunk.new_lines;

        // A blank last line may be the gap before the next directive rather
        // than context.
        if found.is_none()
            && pattern.last().is_some_and(String::is_empty)
            && new_slice.last().is_some_and(String::is_empty)
        {
            pattern = &pattern[..pattern.len() - 1];
            new_slice = &new_slice[..new_slice.len() - 1];
            found = seek_sequence(original_lines, pattern, line_index, chunk.is_end_of_file);
        }

        if let Some(start_idx) = found {
            replacements.push((start_idx, pattern.len(), new_slice));
            line_index = start_idx + pattern.len();
        } else {
            anyhow::bail!(
                "Failed to find expected lines in {} (context and removed lines must match exactly, indentation included):\n{}",
                path.display(),
                chunk.old_lines.join("\n"),
            );
        }
    }

    replacements.sort_by(|(a, _, _), (b, _, _)| a.cmp(b));
    Ok(replacements)
}

fn apply_replacements<'a>(
    original_lines: &[&'a str],
    replacements: &[(usize, usize, &'a [String])],
    mixed_eol: bool,
) -> Vec<Cow<'a, str>> {
    let non_overlapping = replacements
        .windows(2)
        .all(|pair| pair[0].0.saturating_add(pair[0].1) <= pair[1].0);
    if non_overlapping {
        let mut out: Vec<Cow<'a, str>> = Vec::with_capacity(original_lines.len() + replacements.len() * 2);
        let mut cursor = 0usize;
        for &(start_idx, old_len, new_segment) in replacements {
            let start = start_idx.min(original_lines.len());
            let end = start.saturating_add(old_len).min(original_lines.len());
            out.extend(original_lines[cursor..start].iter().copied().map(Cow::Borrowed));
            let replaced: Vec<Cow<'a, str>> = original_lines[start..end].iter().copied().map(Cow::Borrowed).collect();
            let has_pieces = replaced.iter().any(|line| names::has_pieces(line));
            if (mixed_eol || has_pieces) && !replaced.is_empty() {
                out.extend(keep_unchanged_bytes(&replaced, new_segment, has_pieces));
            } else {
                out.extend(new_segment.iter().map(|line| Cow::Borrowed(line.as_str())));
            }
            cursor = end;
        }
        out.extend(original_lines[cursor..].iter().copied().map(Cow::Borrowed));
        return out;
    }

    let mut lines: Vec<Cow<'a, str>> = original_lines.iter().copied().map(Cow::Borrowed).collect();
    for &(start_idx, old_len, new_segment) in replacements.iter().rev() {
        let start = start_idx.min(lines.len());
        let end = start.saturating_add(old_len).min(lines.len());
        let replaced: Vec<Cow<'a, str>> = lines.drain(start..end).collect();
        let has_pieces = replaced.iter().any(|line| names::has_pieces(line));
        if (mixed_eol || has_pieces) && !replaced.is_empty() {
            let segment = keep_unchanged_bytes(&replaced, new_segment, has_pieces);
            lines.splice(start..start, segment);
        } else {
            lines.splice(
                start..start,
                new_segment.iter().map(|line| Cow::Borrowed(line.as_str())),
            );
        }
    }
    lines
}

/// `segment` with each line the patch kept unchanged taken from `replaced`,
/// byte for byte.
///
/// A patch line has no carriage return, so in a file with mixed endings a
/// context line copied from the patch would silently lose its `\r`. Likewise,
/// when a replaced slice holds decomposed (NFD) letters, untouched context lines
/// keep their exact bytes while changed lines follow the slice's NFD spelling.
fn keep_unchanged_bytes<'a>(replaced: &[Cow<'a, str>], segment: &'a [String], in_pieces: bool) -> Vec<Cow<'a, str>> {
    let mut out = Vec::with_capacity(segment.len());
    let mut next = 0;
    for line in segment {
        let same = replaced[next..].iter().position(|original| {
            let stripped = original.strip_suffix('\r').unwrap_or(original);
            stripped == line || (in_pieces && names::composed(stripped) == names::composed(line))
        });
        match same {
            Some(offset) => {
                out.push(replaced[next + offset].clone());
                next += offset + 1;
            }
            None if in_pieces => out.push(Cow::Owned(names::in_pieces(line))),
            None => out.push(Cow::Borrowed(line.as_str())),
        }
    }
    out
}

/// The first place at or after `start` where the file has `pattern`, trying
/// exact bytes first and falling back to NFC-canonical line equality when the
/// file or pattern contains decomposed characters.
fn seek_sequence(lines: &[&str], pattern: &[String], start: usize, eof: bool) -> Option<usize> {
    if pattern.is_empty() {
        return Some(start);
    }
    let last_start = lines.len().checked_sub(pattern.len())?;
    let search_start = if eof { last_start } else { start };
    (search_start..=last_start)
        .find(|&index| {
            lines[index..index + pattern.len()]
                .iter()
                .zip(pattern)
                .all(|(line, wanted)| line.strip_suffix('\r').unwrap_or(line) == wanted)
        })
        .or_else(|| {
            let composed_pat: Vec<Cow<'_, str>> = pattern.iter().map(|wanted| names::composed(wanted)).collect();
            (search_start..=last_start).find(|&index| {
                lines[index..index + pattern.len()]
                    .iter()
                    .zip(&composed_pat)
                    .all(|(line, wanted)| names::composed(line.strip_suffix('\r').unwrap_or(line)) == *wanted)
            })
        })
}

/// A line that would otherwise be dropped, together with the hunks after it.
fn unexpected_line(path: &str, index: usize, line: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "Update File '{path}': patch line {} starts with none of ' ', '+', '-' or '@@': {line}",
        index + 1
    )
}

fn parse_apply_patch(input: &str) -> Result<Vec<PatchHunk>> {
    let lines: Vec<&str> = input.lines().collect();

    let start = lines
        .iter()
        .position(|l| l.trim() == "*** Begin Patch")
        .ok_or_else(|| anyhow::anyhow!("Patch must contain *** Begin Patch"))?;

    let mut hunks = Vec::new();
    let mut i = start + 1;

    while i < lines.len() {
        let line = lines[i].trim_end();
        if line.trim() == "*** End Patch" {
            break;
        }

        if let Some(path) = line.strip_prefix("*** Add File: ") {
            let path = path.trim().to_string();
            i += 1;
            let mut contents = String::new();
            let mut after_blank = false;
            while i < lines.len() {
                let current = lines[i];
                if current.starts_with("*** ") {
                    break;
                }
                match current.strip_prefix('+') {
                    Some(added) if !after_blank => {
                        contents.push_str(added);
                        contents.push('\n');
                    }
                    // Blank lines may only separate the body from what follows.
                    None if current.trim().is_empty() => after_blank = true,
                    _ => anyhow::bail!(
                        "Add File '{path}': a line at or just before patch line {} does not start with '+'. Every line of a new file does, blank ones too.",
                        i + 1
                    ),
                }
                i += 1;
            }
            hunks.push(PatchHunk::AddFile { path, contents });
            continue;
        }

        if let Some(path) = line.strip_prefix("*** Delete File: ") {
            hunks.push(PatchHunk::DeleteFile {
                path: path.trim().to_string(),
            });
            i += 1;
            continue;
        }

        if let Some(path) = line.strip_prefix("*** Update File: ") {
            let path = path.trim().to_string();
            i += 1;

            let mut move_to = None;
            if i < lines.len()
                && let Some(target) = lines[i].trim_end().strip_prefix("*** Move to: ")
            {
                move_to = Some(target.trim().to_string());
                i += 1;
            }

            let mut chunks = Vec::new();
            let mut is_first_chunk = true;

            while i < lines.len() {
                let current = lines[i].trim_end();

                if current.starts_with("*** ") && current != "*** End of File" {
                    break;
                }

                if current.trim().is_empty()
                    && !current.starts_with(' ')
                    && !current.starts_with('+')
                    && !current.starts_with('-')
                {
                    i += 1;
                    continue;
                }

                let change_context;
                if current == "@@" {
                    change_context = None;
                    i += 1;
                } else if let Some(ctx) = current.strip_prefix("@@ ") {
                    change_context = Some(ctx.to_string());
                    i += 1;
                } else if is_first_chunk {
                    change_context = None;
                } else {
                    return Err(unexpected_line(&path, i, lines[i]));
                }

                let mut old_lines = Vec::new();
                let mut new_lines = Vec::new();
                let mut is_end_of_file = false;
                let mut had_diff_lines = false;

                while i < lines.len() {
                    let cl = lines[i];

                    if cl == "*** End of File" {
                        is_end_of_file = true;
                        i += 1;
                        break;
                    }

                    if cl.starts_with("*** ") || cl.starts_with("@@") {
                        break;
                    }

                    if let Some(content) = cl.strip_prefix(' ') {
                        old_lines.push(content.to_string());
                        new_lines.push(content.to_string());
                        had_diff_lines = true;
                    } else if let Some(content) = cl.strip_prefix('+') {
                        new_lines.push(content.to_string());
                        had_diff_lines = true;
                    } else if let Some(content) = cl.strip_prefix('-') {
                        old_lines.push(content.to_string());
                        had_diff_lines = true;
                    } else if cl.is_empty() {
                        old_lines.push(String::new());
                        new_lines.push(String::new());
                        had_diff_lines = true;
                    } else {
                        if had_diff_lines && !cl.starts_with('\\') {
                            return Err(unexpected_line(&path, i, cl));
                        }
                        i += 1;
                        continue;
                    }

                    i += 1;
                }

                if had_diff_lines || change_context.is_some() {
                    chunks.push(UpdateFileChunk {
                        change_context,
                        old_lines,
                        new_lines,
                        is_end_of_file,
                    });
                }

                is_first_chunk = false;
            }

            if chunks.is_empty() {
                anyhow::bail!("Update file hunk for '{}' has no changes", path);
            }

            hunks.push(PatchHunk::UpdateFile { path, move_to, chunks });
            continue;
        }

        i += 1;
    }

    if hunks.is_empty() {
        anyhow::bail!("No valid patch directives found");
    }

    Ok(hunks)
}

#[cfg(test)]
#[path = "apply_patch_tests.rs"]
mod apply_patch_tests;
