//! Structural search and rewrite over tree-sitter grammars.
//!
//! Both tools are opt-in (`[tools] ast_tools = true`). `ast_grep` answers
//! "where does this shape occur" without a regex over text; `ast_edit` applies
//! an ast-grep pattern rewrite and refuses to write unless the caller pins the
//! replacement count it expects. A preview is the default so a mistaken pattern
//! costs nothing.

use super::{ConcurrencyClass, Tool, ToolContext, ToolEffects, ToolOutput};
use crate::bus::{FileOp, FileTouch};
use anyhow::Result;
use async_trait::async_trait;
use horon_agent_ast::{CompiledPattern, Lang, Match as AstMatch};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// Files one `ast_grep` call may parse, so a search from `/` cannot spin.
const MAX_FILES: usize = 1000;
/// Matches one `ast_grep` call returns by default.
const DEFAULT_LIMIT: usize = 100;

/// `[tools] ast_tools`, off by default.
pub(crate) fn enabled() -> bool {
    crate::config::config().tools.ast_tools
}

fn resolve_lang(explicit: Option<&str>, path: &Path) -> Result<Lang> {
    match explicit {
        Some(name) => Lang::from_name(name).ok_or_else(|| {
            anyhow::anyhow!(
                "Unknown language '{name}'; supported: {}",
                horon_agent_ast::supported_names().join(", ")
            )
        }),
        None => Lang::from_path(path)
            .ok_or_else(|| anyhow::anyhow!("Unsupported file type for structural search: {}", path.display())),
    }
}

pub struct AstGrepTool;

impl AstGrepTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AstGrepInput {
    #[serde(default, rename = "intent")]
    _intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    pattern: String,
    /// One path or several; `paths` is accepted too, so a call that used the
    /// edit tool's field name still searches what it named instead of
    /// silently searching the working directory.
    #[serde(
        default,
        alias = "paths",
        deserialize_with = "super::serde_coerce::strings_one_or_many"
    )]
    path: Vec<String>,
    #[serde(default)]
    lang: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

/// The directory a glob starts from and the rest of it: `src/**/*.rs` is
/// `**/*.rs` in `src`. A path that names one thing is no glob.
pub(super) fn split_glob(path: &str) -> Option<(&str, &str)> {
    let first = path.find(['*', '?', '[', '{'])?;
    let start = path[..first].rfind(['/', '\\']).map_or(0, |slash| slash + 1);
    Some((if start == 0 { "." } else { &path[..start] }, &path[start..]))
}

fn files_under(root: &Path, only: ignore::overrides::Override) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let walker = ignore::WalkBuilder::new(root)
        .overrides(only)
        .hidden(false)
        .follow_links(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build();
    for entry in walker {
        if files.len() >= MAX_FILES {
            break;
        }
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        if Lang::from_path(entry.path()).is_some() {
            files.push(entry.into_path());
        }
    }
    files
}

#[async_trait]
impl Tool for AstGrepTool {
    fn name(&self) -> &str {
        "ast_grep"
    }

    fn description(&self) -> &str {
        "Search code by syntax shape with an ast-grep pattern."
    }

    fn effects(&self) -> ToolEffects {
        ToolEffects::read()
    }

    fn concurrency_class(&self) -> ConcurrencyClass {
        ConcurrencyClass::Concurrent
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["pattern"],
            "properties": {
                "intent": super::intent_schema_property(),
                "pattern": {
                    "type": "string",
                    "description": "ast-grep pattern such as `foo($A, $B)`; `$$$NAME` captures many nodes."
                },
                "path": {
                    "type": "string",
                    "description": "File, directory or glob to search (or an array of them). Defaults to the working directory."
                },
                "lang": {
                    "type": "string",
                    "description": "Language override (rust, typescript, tsx, javascript, python, go); else by extension."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum matches to report. Default 100."
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let params: AstGrepInput = serde_json::from_value(input)?;
        let explicit_lang = params.lang.as_deref();
        let limit = params.limit.unwrap_or(DEFAULT_LIMIT).max(1);
        let paths = if params.path.is_empty() {
            vec![".".to_string()]
        } else {
            params.path
        };
        let mut roots = Vec::with_capacity(paths.len());
        for path in &paths {
            let named = ctx.resolve_path(Path::new(path));
            // A file whose name holds a bracket is that file.
            let glob = split_glob(path).filter(|_| !named.exists());
            let root = glob.map_or(named, |(start, _)| ctx.resolve_path(Path::new(start)));
            let mut only = ignore::overrides::OverrideBuilder::new(&root);
            if let Some((_, glob)) = glob {
                let normalized = glob.replace('\\', "/");
                // Without the slash, `*.rs` would match in every directory below.
                only.add(&format!("/{normalized}"))?;
            }
            roots.push((root, only.build()?));
        }
        let explicit = explicit_lang
            .map(|name| resolve_lang(Some(name), Path::new("")))
            .transpose()?;

        let withheld = crate::restricted_paths::Withheld::default();
        let mut files = Vec::new();
        let mut seen_files: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
        for (root, only) in &roots {
            super::path_policy::enforce_path("read", root, &ctx)?;
            let meta = match tokio::fs::metadata(root).await {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    anyhow::bail!("Path not found: {}", root.display());
                }
                Err(error) => return Err(error.into()),
            };
            if meta.is_file() {
                if explicit.is_some() || Lang::from_path(root).is_some() {
                    let identity = super::path_policy::resolve_target_realpath(root).unwrap_or_else(|_| root.clone());
                    if seen_files.insert(identity) {
                        files.push(root.clone());
                    }
                }
            } else if meta.is_dir() {
                for walked in files_under(root, only.clone()) {
                    if super::path_policy::enforce_path("read", &walked, &ctx).is_ok()
                        && !withheld.covers(&walked, ctx.working_dir.as_deref())
                    {
                        let identity =
                            super::path_policy::resolve_target_realpath(&walked).unwrap_or_else(|_| walked.clone());
                        if seen_files.insert(identity) {
                            files.push(walked);
                        }
                    }
                }
            } else {
                anyhow::bail!("Not a regular file or directory: {}", root.display());
            }
        }
        let scanned = files.len();
        let base = ctx.resolve_path(Path::new("."));
        let mut grouped: BTreeMap<String, Vec<AstMatch>> = BTreeMap::new();
        let mut compiled: HashMap<Lang, CompiledPattern> = HashMap::new();
        let mut total = 0usize;

        for file in files {
            if total >= limit {
                break;
            }
            let lang = match explicit {
                Some(lang) => lang,
                None => match Lang::from_path(&file) {
                    Some(lang) => lang,
                    None => continue,
                },
            };
            let Ok(source) = super::file_write::read_regular_text(&file).await else {
                continue;
            };
            let matcher = match compiled.entry(lang) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(CompiledPattern::new(&params.pattern, lang)?)
                }
            };
            let found = matcher.find(&source);
            if found.is_empty() {
                continue;
            }
            let display = super::path_suffix::relative_display(&base, &file);
            let bucket = grouped.entry(display).or_default();
            for found in found {
                if total >= limit {
                    break;
                }
                total += 1;
                bucket.push(found);
            }
        }

        if total == 0 {
            // Where it looked is part of the answer: a zero from the wrong root
            // reads like the code not existing.
            let searched: Vec<String> = paths
                .iter()
                .map(|path| ctx.resolve_path(Path::new(path)).display().to_string())
                .collect();
            return Ok(ToolOutput::new(format!(
                "No matches for `{}` in {} ({scanned} file(s) of a supported language scanned).{}",
                params.pattern,
                searched.join(", "),
                withheld.note()
            )));
        }

        let mut body = String::new();
        let mut first_file = true;
        for (path, matches) in &grouped {
            if !first_file {
                body.push('\n');
            }
            first_file = false;
            for found in matches {
                let first_line = found.text.lines().next().unwrap_or("").trim();
                body.push_str(&format!(
                    "{}:{}-{}: {}\n",
                    path, found.start_line, found.end_line, first_line
                ));
            }
        }
        if total >= limit {
            body.push_str(&format!("\n(match limit {limit} reached)"));
        }
        Ok(ToolOutput::new(body))
    }
}

pub struct AstEditTool;

impl AstEditTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AstEditInput {
    #[serde(default)]
    intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    #[serde(default)]
    ops: Vec<AstEditOp>,
    /// The one rewrite of a call that did not put it in `ops`.
    #[serde(default)]
    pattern: Option<String>,
    #[serde(default)]
    rewrite: Option<String>,
    #[serde(
        default,
        alias = "path",
        deserialize_with = "super::serde_coerce::strings_one_or_many"
    )]
    paths: Vec<String>,
    #[serde(default)]
    lang: Option<String>,
    #[serde(default)]
    expected_replacements: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AstEditOp {
    pattern: String,
    rewrite: String,
}

struct FilePlan {
    path: PathBuf,
    display: String,
    original: String,
    rewritten: String,
    replacements: usize,
}

#[async_trait]
impl Tool for AstEditTool {
    fn name(&self) -> &str {
        "ast_edit"
    }

    fn description(&self) -> &str {
        "Rewrite code with an ast-grep pattern and template."
    }

    fn effects(&self) -> ToolEffects {
        ToolEffects::write()
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["ops", "paths"],
            "properties": {
                "intent": super::intent_schema_property(),
                "ops": {
                    "type": "array",
                    "description": "Pattern rewrites applied in order to every file.",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "required": ["pattern", "rewrite"],
                        "properties": {
                            "pattern": {"type": "string", "description": "ast-grep pattern to match."},
                            "rewrite": {"type": "string", "description": "Replacement template; `$NAME` inserts the captured node."}
                        }
                    }
                },
                "paths": {
                    "type": "array",
                    "description": "Files to rewrite. Directories are not walked; name the files.",
                    "items": {"type": "string"},
                    "minItems": 1
                },
                "lang": {
                    "type": "string",
                    "description": "Language override: rust, typescript, tsx, javascript, python, go. Inferred per file when omitted."
                },
                "expected_replacements": {
                    "type": "integer",
                    "description": "Total replacements the caller expects. Omit to preview without writing; a mismatch refuses the call."
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let mut params: AstEditInput = serde_json::from_value(input)?;
        match (params.pattern.take(), params.rewrite.take()) {
            (Some(pattern), Some(rewrite)) if params.ops.is_empty() => params.ops.push(AstEditOp { pattern, rewrite }),
            (None, None) => {}
            _ => anyhow::bail!("`ops` takes every rewrite as {{pattern, rewrite}}."),
        }
        if params.ops.is_empty() {
            anyhow::bail!("`ops` must contain at least one pattern rewrite.");
        }
        if params.paths.is_empty() {
            anyhow::bail!("`paths` must name at least one file.");
        }
        let explicit = params
            .lang
            .as_deref()
            .map(|name| resolve_lang(Some(name), Path::new("")))
            .transpose()?;

        let mut resolved_targets: Vec<(&str, PathBuf)> = Vec::with_capacity(params.paths.len());
        let mut seen_identities: HashMap<PathBuf, &str> = HashMap::with_capacity(params.paths.len());
        for authored in &params.paths {
            let path = ctx.resolve_path(Path::new(authored));
            super::path_policy::enforce_path("write", &path, &ctx)?;
            let meta = match tokio::fs::metadata(&path).await {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    if split_glob(authored).is_some() {
                        anyhow::bail!(
                            "File not found: {authored}. `paths` takes no glob: `ast_grep` with this one as its `path` lists the files to name."
                        );
                    }
                    anyhow::bail!("File not found: {authored}");
                }
                Err(error) => return Err(super::file_write::unreadable_text(authored, &error)),
            };
            if !meta.is_file() {
                anyhow::bail!("Not a regular file: {authored}; name the files to rewrite.");
            }
            let identity = super::path_policy::resolve_target_realpath(&path).unwrap_or_else(|_| path.clone());
            if let Some(first) = seen_identities.insert(identity, authored.as_str()) {
                if first == authored.as_str() {
                    anyhow::bail!("Duplicate path in `paths`: {authored} is listed more than once.");
                }
                anyhow::bail!("Duplicate path in `paths`: {authored} resolves to the same file as {first}.");
            }
            resolved_targets.push((authored.as_str(), path));
        }

        let _locks = super::file_lock::lock_all(resolved_targets.iter().map(|(_, path)| path.clone())).await;

        let mut compiled_ops: HashMap<Lang, Vec<CompiledPattern>> = HashMap::new();
        let mut plans: Vec<FilePlan> = Vec::with_capacity(resolved_targets.len());
        for (authored, path) in resolved_targets {
            let lang = match explicit {
                Some(lang) => lang,
                None => resolve_lang(None, &path)?,
            };
            let original = super::file_write::read_regular_text(&path)
                .await
                .map_err(|error| super::file_write::unreadable_text(authored, &error))?;
            let patterns = match compiled_ops.entry(lang) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let mut compiled = Vec::with_capacity(params.ops.len());
                    for op in &params.ops {
                        compiled.push(CompiledPattern::new(&op.pattern, lang)?);
                    }
                    entry.insert(compiled)
                }
            };
            let mut rewritten = original.clone();
            let mut replacements = 0usize;
            for (pattern, op) in patterns.iter().zip(&params.ops) {
                let rewrite = super::file_write::in_line_endings_of(&original, &op.rewrite);
                let (next, count) = pattern.rewrite(&rewritten, &rewrite)?;
                rewritten = next;
                replacements += count;
            }
            plans.push(FilePlan {
                path,
                display: authored.to_owned(),
                original,
                rewritten,
                replacements,
            });
        }

        let total: usize = plans.iter().map(|plan| plan.replacements).sum();
        let changed: Vec<&FilePlan> = plans.iter().filter(|plan| plan.original != plan.rewritten).collect();

        let Some(expected) = params.expected_replacements else {
            let mut body =
                format!("Preview only — no files changed. Re-run with expected_replacements={total} to apply.\n");
            for plan in &changed {
                let diff = super::file_diff::unified(&plan.display, &plan.display, &plan.original, &plan.rewritten);
                body.push('\n');
                body.push_str(diff.trim_end());
                body.push('\n');
            }
            if changed.is_empty() {
                body.push_str("\nNo file content would change.\n");
            }
            return Ok(ToolOutput::new(body));
        };

        if expected != total {
            anyhow::bail!("Expected {expected} replacements but the files now produce {total}. Nothing written.");
        }
        if changed.is_empty() {
            return Ok(ToolOutput::new(format!(
                "No changes: the pattern rewrites reproduce the current content of {}.",
                params.paths.join(", ")
            )));
        }

        for plan in &changed {
            if let Some(refusal) = super::generated_guard::refusal(&plan.path, &plan.display) {
                anyhow::bail!(refusal);
            }
        }

        // Records what was written also when a later file fails.
        let mut journal = super::undo::Journal::begin(&ctx);
        for plan in &changed {
            let before = super::undo::capture(&plan.path).await;
            if before != super::undo::bytes(plan.original.as_bytes()) {
                anyhow::bail!(
                    "{} changed while its rewrite was computed; it and the files after it were not written. Run the call again.",
                    plan.display
                );
            }
            journal.wrote(super::file_write::replace(&plan.path, plan.rewritten.as_bytes(), Some(before)).await?);
        }
        drop(journal);

        let mut body = format!(
            "Edited {} file{}: {total} replacement{}\n",
            changed.len(),
            if changed.len() == 1 { "" } else { "s" },
            if total == 1 { "" } else { "s" }
        );
        let intent = params
            .intent
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        for plan in &changed {
            let (diff, stats) =
                super::file_diff::unified_with_stats(&plan.display, &plan.display, &plan.original, &plan.rewritten);
            super::edit_stats::record_counts(&ctx, stats).await;
            super::edit_diagnostics::publish(FileTouch {
                session_id: ctx.session_id.clone(),
                path: plan.path.clone(),
                op: FileOp::Edit,
                intent: intent.map(str::to_owned),
                summary: Some(format!(
                    "ast-grep rewrite: {} replacement{}",
                    plan.replacements,
                    if plan.replacements == 1 { "" } else { "s" }
                )),
                detail: super::file_diff::touch_preview(&diff),
            });
            body.push('\n');
            body.push_str(diff.trim_end());
            body.push('\n');
        }
        Ok(ToolOutput::new(body).with_title(params.paths.join(", ")))
    }
}
