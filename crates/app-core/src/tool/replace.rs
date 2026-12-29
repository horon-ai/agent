//! `replace`: literal or regex search-and-replace across one file or many.
//!
//! Exists so agents never need `sed -i`, `perl -pi`, or ad-hoc Python for
//! bulk edits. Every file is computed in memory first. If any check fails
//! (bad pattern, count mismatch, unreadable file) nothing is written.

use super::{Tool, ToolContext, ToolOutput};
use crate::bus::{FileOp, FileTouch};
use anyhow::{Context as _, Result};
use async_trait::async_trait;
use regex::{NoExpand, Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const MAX_FILES: usize = 2000;
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
const PREVIEW_FILES: usize = 20;

pub struct ReplaceTool;

impl ReplaceTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplaceInput {
    #[serde(default)]
    intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    pattern: String,
    replacement: String,
    /// File or directory. Defaults to the working directory.
    #[serde(default)]
    path: Option<String>,
    /// Glob filter relative to `path`, e.g. `**/*.rs`.
    #[serde(default)]
    glob: Option<String>,
    #[serde(default)]
    regex: bool,
    #[serde(default)]
    case_insensitive: bool,
    #[serde(default)]
    multiline: bool,
    #[serde(default)]
    expected_count: Option<usize>,
    #[serde(default)]
    dry_run: bool,
}

struct Matcher {
    regex: Regex,
    literal: bool,
}

impl Matcher {
    fn new(input: &ReplaceInput) -> Result<Self> {
        anyhow::ensure!(!input.pattern.is_empty(), "pattern must not be empty");
        let source = if input.regex {
            input.pattern.clone()
        } else {
            regex::escape(&input.pattern)
        };
        let regex = RegexBuilder::new(&source)
            .case_insensitive(input.case_insensitive)
            .multi_line(input.multiline)
            .dot_matches_new_line(input.multiline)
            .build()
            .with_context(|| format!("invalid regex: {}", input.pattern))?;
        if input.regex
            && let Some(name) = unknown_reference(&regex, &input.replacement)
        {
            anyhow::bail!(
                "The replacement names capture group {name:?}, which the pattern does not define, so nothing was written. Write ${{1}} to end a group's name before more text, or $$ for a literal $."
            );
        }
        Ok(Self {
            regex,
            literal: !input.regex,
        })
    }

    /// Returns the new content and number of matches.
    fn apply(&self, content: &str, replacement: &str) -> (String, usize) {
        let count = self.regex.find_iter(content).count();
        if count == 0 {
            return (content.to_string(), 0);
        }
        let replacement = &*super::file_write::in_line_endings_of(content, replacement);
        let replaced = if self.literal {
            self.regex.replace_all(content, NoExpand(replacement))
        } else {
            self.regex.replace_all(content, replacement)
        };
        (replaced.into_owned(), count)
    }
}

/// The first group reference in `replacement` that `regex` does not define.
///
/// The regex crate expands one to nothing, so `$1xt` (the group named `1xt`)
/// would delete every match without a word.
fn unknown_reference<'a>(regex: &Regex, replacement: &'a str) -> Option<&'a str> {
    let mut rest = replacement;
    while let Some(at) = rest.find('$') {
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix('$') {
            rest = after;
            continue;
        }
        let braced = rest.strip_prefix('{').and_then(|inner| inner.split_once('}'));
        let (name, after) = braced.unwrap_or_else(|| {
            let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
            rest.split_at(end.unwrap_or(rest.len()))
        });
        rest = after;
        // A `$` no name follows is plain text.
        if name.is_empty() && braced.is_none() {
            continue;
        }
        let known = match name.parse::<usize>() {
            Ok(index) => index < regex.captures_len(),
            Err(_) => regex.capture_names().flatten().any(|defined| defined == name),
        };
        if !known {
            return Some(name);
        }
    }
    None
}

struct FileChange {
    display: String,
    path: PathBuf,
    before: String,
    after: String,
    count: usize,
    /// Whether `before` came from the disk rather than an editor's buffer.
    on_disk: bool,
}

#[async_trait]
impl Tool for ReplaceTool {
    fn name(&self) -> &str {
        "replace"
    }

    fn description(&self) -> &str {
        "Literal or regex replace across files. All apply or none do."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["pattern", "replacement"],
            "properties": {
                "intent": super::intent_schema_property(),
                "pattern": {
                    "type": "string",
                    "description": "Text to find. Literal unless regex=true."
                },
                "replacement": {
                    "type": "string",
                    "description": "Replacement; with regex=true, $1 / ${name} expand capture groups."
                },
                "path": {
                    "type": "string",
                    "description": "File or directory to search. Defaults to the working directory."
                },
                "glob": {
                    "type": "string",
                    "description": "File filter relative to path, e.g. **/*.rs. Respects .gitignore."
                },
                "regex": {"type": "boolean", "description": "Treat pattern as a Rust regex."},
                "case_insensitive": {"type": "boolean"},
                "multiline": {
                    "type": "boolean",
                    "description": "^/$ match at line boundaries and . matches newlines."
                },
                "expected_count": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Total matches expected across all files. Nothing is written if the actual count differs."
                },
                "dry_run": {
                    "type": "boolean",
                    "description": "Report matches and diff without writing."
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        super::path_policy::enforce("replace", &input, &ctx)?;
        let params: ReplaceInput = serde_json::from_value(input)?;
        let matcher = Matcher::new(&params)?;
        let root = ctx.resolve_path(Path::new(params.path.as_deref().unwrap_or(".")));
        anyhow::ensure!(root.exists(), "Path not found: {}", root.display());

        let files = {
            let root = root.clone();
            let glob = params.glob.clone();
            tokio::task::spawn_blocking(move || collect_files(&root, glob.as_deref())).await??
        };

        let workspace = ctx.resolve_path(Path::new("."));
        let mut changes = Vec::new();
        let mut skipped = Vec::new();
        let walk_mode = !root.is_file();
        let withheld = crate::restricted_paths::Withheld::default();
        let _locks = super::file_lock::lock_all(files.iter().cloned()).await;
        for file in files {
            if walk_mode
                && (super::path_policy::enforce_path("write", &file, &ctx).is_err()
                    || withheld.covers(&file, ctx.working_dir.as_deref()))
            {
                continue;
            }
            let (before, on_disk) = match super::client_fs::read_text(&file, &ctx).await? {
                super::client_fs::TextRead::Client(text) => (text, false),
                super::client_fs::TextRead::NotFound => continue,
                super::client_fs::TextRead::Local => match super::file_write::read_regular_text(&file).await {
                    Ok(text) => (text, true),
                    Err(_) => continue, // binary or unreadable
                },
            };
            let (after, count) = matcher.apply(&before, &params.replacement);
            if count == 0 {
                continue;
            }
            let display = super::path_suffix::relative_display(&workspace, &file);
            if super::generated_guard::refusal(&file, &display).is_some() {
                skipped.push(display);
                continue;
            }
            changes.push(FileChange {
                display,
                path: file,
                before,
                after,
                count,
                on_disk,
            });
        }

        let total: usize = changes.iter().map(|change| change.count).sum();
        if total == 0 {
            if !skipped.is_empty() {
                let listing: Vec<String> = skipped.iter().map(|display| format!("  - {display}")).collect();
                anyhow::bail!(
                    "No editable matches: {} matched file{} are auto-generated and were skipped. Nothing written.\n{}{}",
                    skipped.len(),
                    plural_s(skipped.len()),
                    listing.join("\n"),
                    withheld.note()
                );
            }
            anyhow::bail!(
                "No matches for {:?} under {}. Nothing written.{}",
                params.pattern,
                root.display(),
                withheld.note()
            );
        }
        if let Some(expected) = params.expected_count
            && expected != total
        {
            anyhow::bail!(
                "Expected {expected} match{} but found {total} across {} file{}. Nothing written.\n{}{}",
                plural_es(expected),
                changes.len(),
                plural_s(changes.len()),
                summary_lines(&changes),
                withheld.note()
            );
        }

        let mut unified = String::new();
        for change in &changes {
            unified.push_str(&super::file_diff::unified(
                &change.display,
                &change.display,
                &change.before,
                &change.after,
            ));
        }

        let verb = if params.dry_run { "Would replace" } else { "Replaced" };
        let mut body = format!(
            "{verb} {total} match{} in {} file{}\n{}",
            plural_es(total),
            changes.len(),
            plural_s(changes.len()),
            summary_lines(&changes)
        );
        if !skipped.is_empty() {
            body.push_str(&format!(
                "\nSkipped {} auto-generated file{} (see [tools] block_auto_generated):\n",
                skipped.len(),
                plural_s(skipped.len())
            ));
            for display in &skipped {
                body.push_str(&format!("  - {display}\n"));
            }
        }

        body.push_str(withheld.note());

        if !params.dry_run {
            let config_watch = super::config_edit_notice::ConfigEditWatch::begin();
            let mut journal = super::undo::Journal::begin(&ctx);
            for change in &changes {
                let wrote_to_client = super::client_fs::write_text(&change.path, &change.after, &ctx).await?;
                if !wrote_to_client {
                    // The matches were read from the disk or from the editor's
                    // buffer; only a disk file can have moved on since.
                    let before = super::undo::capture(&change.path).await;
                    if change.on_disk && before != super::undo::bytes(change.before.as_bytes()) {
                        anyhow::bail!(
                            "{} changed while the replacement was computed; it and the files after it were not written. Run the call again.",
                            change.display
                        );
                    }
                    let written =
                        super::file_write::replace(&change.path, change.after.as_bytes(), Some(before)).await?;
                    journal.wrote(written);
                }
                super::edit_stats::record(&ctx, &change.before, &change.after, false).await;
                super::edit_diagnostics::publish(FileTouch {
                    session_id: ctx.session_id.clone(),
                    path: change.path.clone(),
                    op: FileOp::Edit,
                    intent: params.intent.clone().filter(|value| !value.trim().is_empty()),
                    summary: Some(format!("replaced {} match{}", change.count, plural_es(change.count))),
                    detail: None,
                });
            }
            config_watch.finish(&mut body);
        }

        let title = if changes.len() == 1 {
            changes[0].display.clone()
        } else {
            format!("{} files", changes.len())
        };
        // A dry run wrote nothing, so it reports no changed file to a client
        // that renders diffs.
        let diff_entries: Vec<(std::path::PathBuf, Option<String>, String)> = if params.dry_run {
            Vec::new()
        } else {
            changes
                .iter()
                .map(|change| (change.path.clone(), Some(change.before.clone()), change.after.clone()))
                .collect()
        };
        Ok(super::file_diff::attach_file_diffs(
            super::file_diff::attach(ToolOutput::new(body).with_title(title), unified),
            diff_entries,
        ))
    }
}

fn collect_files(root: &Path, glob: Option<&str>) -> Result<Vec<PathBuf>> {
    if root.is_file() {
        return Ok(vec![root.to_path_buf()]);
    }
    let globs = glob
        .map(|glob| crate::globs::Globs::new(glob).with_context(|| format!("invalid glob: {glob}")))
        .transpose()?;
    let options = glob::MatchOptions {
        require_literal_separator: true,
        ..Default::default()
    };
    let mut files = Vec::new();
    for entry in ignore::WalkBuilder::new(root).hidden(false).build() {
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        if path.components().any(|part| part.as_os_str() == ".git") {
            continue;
        }
        if entry.metadata().is_ok_and(|meta| meta.len() > MAX_FILE_BYTES) {
            continue;
        }
        if let Some(globs) = &globs {
            let relative = path.strip_prefix(root).unwrap_or(path);
            let matches = globs.any(|pattern| {
                pattern.matches_path_with(relative, options)
                    // `*.rs` should also match nested files, like ripgrep's -g.
                    || (!pattern.as_str().contains('/')
                        && relative
                            .file_name()
                            .is_some_and(|name| pattern.matches_with(&name.to_string_lossy(), options)))
            });
            if !matches {
                continue;
            }
        }
        files.push(path.to_path_buf());
        anyhow::ensure!(
            files.len() <= MAX_FILES,
            "More than {MAX_FILES} files matched. Narrow path or glob."
        );
    }
    files.sort();
    Ok(files)
}

fn summary_lines(changes: &[FileChange]) -> String {
    let mut lines: Vec<String> = changes
        .iter()
        .take(PREVIEW_FILES)
        .map(|change| {
            format!(
                "  ✓ {}: {} match{}",
                change.display,
                change.count,
                plural_es(change.count)
            )
        })
        .collect();
    if changes.len() > PREVIEW_FILES {
        lines.push(format!("  … {} more files", changes.len() - PREVIEW_FILES));
    }
    lines.join("\n")
}

fn plural_s(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

fn plural_es(count: usize) -> &'static str {
    if count == 1 { "" } else { "es" }
}
