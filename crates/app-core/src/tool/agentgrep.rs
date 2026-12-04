use super::{Tool, ToolContext, ToolEffects, ToolOutput};
use crate::message::{ContentBlock, ToolCall};
use crate::session::Session;
use crate::storage;
use crate::{logging, util};
use ::agentgrep::cli::{FindArgs, FullRegionMode, GrepArgs, OutlineArgs, SmartArgs};
use ::agentgrep::find::{FindResult, run_find};
use ::agentgrep::outline::run_outline;
use ::agentgrep::search::{GrepResult, run_grep};
use ::agentgrep::smart_dsl::{SmartQuery, parse_smart_query};
use ::agentgrep::smart_engine::{SmartResult, run_smart};
use anyhow::Result;
use async_trait::async_trait;
use horon_agent_time::Timestamp;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

const AGENTGREP_FOREGROUND_BUDGET: Duration = Duration::from_secs(5);

mod args;
mod context;
mod locate;

use self::args::{
    build_find_args, build_grep_args_with_note, build_outline_args, build_smart_args_and_query, resolve_search_root,
    summarize_agentgrep_request,
};
#[cfg(test)]
use self::args::{build_grep_args, trace_or_smart_terms_owned};
use self::context::maybe_write_context_json;
#[cfg(test)]
use self::context::{collect_bash_exposure, collect_trace_exposure, tune_known_file, tune_known_region};
use ::agentgrep::render::{render_find_output, render_grep_output, render_outline_output, render_smart_output};

#[derive(Debug, Deserialize)]
struct AgentGrepInput {
    #[serde(default = "default_agentgrep_mode")]
    mode: String,
    // `pattern` accepted for legacy grep-tool calls aliased to agentgrep.
    #[serde(default, alias = "pattern")]
    query: Option<String>,
    // `file_path` accepted because agents frequently pass it instead of `file`.
    #[serde(
        default,
        alias = "file_path",
        deserialize_with = "super::serde_coerce::opt_string_empty_as_none"
    )]
    file: Option<String>,
    #[serde(default)]
    terms: Option<Vec<String>>,
    #[serde(default)]
    regex: Option<bool>,
    #[serde(default, deserialize_with = "super::serde_coerce::opt_string_empty_as_none")]
    path: Option<String>,
    // `include` accepted for legacy grep-tool calls aliased to agentgrep.
    #[serde(
        default,
        alias = "include",
        deserialize_with = "super::serde_coerce::opt_string_empty_as_none"
    )]
    glob: Option<String>,
    #[serde(
        rename = "type",
        default,
        deserialize_with = "super::serde_coerce::opt_string_empty_as_none"
    )]
    file_type: Option<String>,
    #[serde(default)]
    hidden: Option<bool>,
    #[serde(default)]
    no_ignore: Option<bool>,
    #[serde(default)]
    max_files: Option<usize>,
    #[serde(default)]
    max_regions: Option<usize>,
    #[serde(default, deserialize_with = "super::serde_coerce::opt_string_empty_as_none")]
    full_region: Option<String>,
    #[serde(default)]
    debug_plan: Option<bool>,
    #[serde(default)]
    debug_score: Option<bool>,
    #[serde(default)]
    paths_only: Option<bool>,
    #[serde(flatten)]
    grep_context: args::GrepContext,
}

/// Default cap on rendered grep matches.
///
/// Generous enough that ordinary code searches are unaffected (most return far
/// fewer), while bounding the pathological case of a common string inside large
/// data files. The match header always reports the true total, so a caller who
/// needs more can raise `max_regions` knowing what they are asking for.
const DEFAULT_GREP_MAX_REGIONS: usize = 200;

fn default_agentgrep_mode() -> String {
    "grep".to_string()
}

#[derive(Debug, Serialize, Default)]
struct AgentGrepHarnessContext {
    version: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    known_regions: Vec<AgentGrepKnownRegion>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    known_files: Vec<AgentGrepKnownFile>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    known_symbols: Vec<AgentGrepKnownSymbol>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    focus_files: Vec<String>,
}

#[derive(Debug, Serialize)]
struct AgentGrepKnownRegion {
    path: String,
    start_line: usize,
    end_line: usize,
    body_confidence: f32,
    current_version_confidence: f32,
    prune_confidence: f32,
    source_strength: &'static str,
    reasons: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
struct AgentGrepKnownFile {
    path: String,
    structure_confidence: f32,
    body_confidence: f32,
    current_version_confidence: f32,
    prune_confidence: f32,
    source_strength: &'static str,
    reasons: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
struct AgentGrepKnownSymbol {
    path: String,
    symbol: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    structure_confidence: f32,
    body_confidence: f32,
    current_version_confidence: f32,
    prune_confidence: f32,
    source_strength: &'static str,
    reasons: Vec<&'static str>,
}

#[derive(Debug, Clone, Copy)]
struct RegionConfidenceProfile {
    body_confidence: f32,
    current_version_confidence: f32,
    prune_confidence: f32,
    source_strength: &'static str,
}

#[derive(Debug, Clone)]
struct PendingTraceRegion {
    path: String,
    kind: Option<&'static str>,
    start_line: usize,
    end_line: usize,
}

#[derive(Debug, Clone)]
struct ToolExposureObservation {
    tool: ToolCall,
    content: String,
    timestamp: Option<Timestamp>,
    message_index: usize,
}

#[derive(Debug, Clone, Copy)]
struct ExposureDescriptor {
    timestamp: Option<Timestamp>,
    message_index: usize,
    total_messages: usize,
    compaction_cutoff: Option<usize>,
}

pub struct AgentGrepTool;

impl AgentGrepTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for AgentGrepTool {
    fn name(&self) -> &str {
        "agentgrep"
    }

    fn description(&self) -> &str {
        "Search text, file names, outlines or relationships."
    }

    fn effects(&self) -> ToolEffects {
        ToolEffects::read()
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "mode": {
                    "type": "string",
                    "enum": ["grep", "find", "outline", "trace", "locate"],
                    "description": "Defaults to grep. locate ranks code locations for a plain-language description in query."
                },
                "query": {
                    "type": "string",
                    "description": "Search text for grep; ranking terms for find."
                },
                "file": {
                    "type": "string",
                    "description": "Required for outline."
                },
                "terms": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Trace DSL terms, e.g. [\"subject:auth_status\"]."
                },
                "regex": {
                    "type": "boolean",
                    "description": "Use regex in grep; defaults to literal."
                },
                "path": {
                    "type": "string",
                    "description": "File or directory; defaults to workspace. .gitignore is honored only inside a git repository."
                },
                "glob": {
                    "type": "string",
                    "description": "File glob, e.g. **/*.rs."
                },
                "type": {
                    "type": "string",
                    "description": "ripgrep file type, e.g. rs or md."
                },
                "max_files": {
                    "type": "integer",
                    "description": "File cap for find/trace."
                },
                "max_regions": {
                    "type": "integer",
                    "description": "Match limit."
                },
                "before": {
                    "type": "integer",
                    "description": "Lines before grep matches (0–20)."
                },
                "after": {
                    "type": "integer",
                    "description": "Lines after grep matches (0–20)."
                },
                "paths_only": {
                    "type": "boolean",
                    "description": "Return paths only."
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        super::path_policy::enforce("agentgrep", &input, &ctx)?;
        let params: AgentGrepInput = serde_json::from_value(input)?;
        let display_name = summarize_background_search(&params);
        let session_id = ctx.session_id.clone();
        let tool_call_id = ctx.tool_call_id.clone();
        // The task record names what the search covers, so a live-background
        // list can show it the same way a shell's command line is shown.
        let command = summarize_agentgrep_request(&params, &ctx, None);
        // A search with no root reports the failure in its own result, so the
        // task record simply carries no directory.
        let search_root = Result::ok(resolve_search_root(&ctx, params.path.as_deref()));
        // The search shells out to ripgrep and walks/reads files (and for
        // trace/outline modes also loads the session and reads more files),
        // all of which is blocking work with no async yield points. Offload it
        // to the blocking pool so we never stall a tokio worker thread. When it
        // ran inline, a single poll of this future executed the whole search to
        // completion, freezing the TUI's select! render/input loop, which made
        // the first cold-cache search feel like it "takes forever" with no
        // spinner and an unresponsive interrupt. This mirrors how the sibling
        // grep/glob/ls tools offload their work.
        let work_handle = tokio::task::spawn_blocking(move || run_agentgrep_blocking(&params, &ctx));
        await_or_background_search(
            work_handle,
            AGENTGREP_FOREGROUND_BUDGET,
            display_name,
            session_id,
            tool_call_id,
            Some(command),
            search_root,
        )
        .await
    }
}

async fn await_or_background_search(
    mut work_handle: tokio::task::JoinHandle<Result<ToolOutput>>,
    foreground_budget: Duration,
    display_name: String,
    session_id: String,
    tool_call_id: String,
    command: Option<String>,
    cwd: Option<std::path::PathBuf>,
) -> Result<ToolOutput> {
    match tokio::time::timeout(foreground_budget, &mut work_handle).await {
        Ok(joined) => joined.map_err(|err| anyhow::anyhow!("agentgrep task failed to join: {err}"))?,
        Err(_) => {
            let manager = crate::background::global();
            let finalized = manager.subscribe_finalized();
            let info = manager
                .adopt_with_options_for_tool_call(
                    "agentgrep",
                    Some(display_name.clone()),
                    &session_id,
                    true,
                    false,
                    &tool_call_id,
                    command.as_deref(),
                    cwd.as_deref(),
                    work_handle,
                )
                .await;
            crate::server::background_work::report_started(
                &session_id,
                &tool_call_id,
                &info.task_id,
                "agentgrep",
                command.as_deref(),
                cwd.as_deref(),
                finalized,
                None,
            );
            Ok(ToolOutput::new(format!(
                    "Search is still running after 5s and is continuing in background.\n\n\
                     Task ID: {}\n\
                     Name: {}\n\n\
                     Use `wait` with action=\"wait\" and task_id=\"{}\" to wait for completion, or action=\"output\" to inspect its output.",
                    info.task_id, display_name, info.task_id,
                ))
                .with_title(display_name.clone())
                .with_metadata(json!({
                    "background": true,
                    "task_id": info.task_id,
                    "display_name": display_name,
                    "output_file": info.output_file.to_string_lossy(),
                    "status_file": info.status_file.to_string_lossy(),
                    "timeout_promoted": true,
                    "foreground_timeout_ms": foreground_budget.as_millis(),
                })))
        }
    }
}

fn summarize_background_search(params: &AgentGrepInput) -> String {
    let subject = params
        .query
        .as_deref()
        .or(params.file.as_deref())
        .or_else(|| {
            params
                .terms
                .as_ref()
                .and_then(|terms| terms.first().map(String::as_str))
        })
        .unwrap_or("workspace");
    format!("agentgrep {}: {}", params.mode, util::truncate_str(subject, 80))
}

fn run_agentgrep_blocking(params: &AgentGrepInput, ctx: &ToolContext) -> Result<ToolOutput> {
    if ctx.working_dir.is_none() {
        let explicit_path = params.path.as_deref().or(params.file.as_deref());
        if explicit_path.is_none_or(|path| !Path::new(path).is_absolute()) {
            anyhow::bail!("agentgrep requires a session working directory unless an absolute path is provided");
        }
    }
    let context_path = maybe_write_context_json(params, ctx)?;
    let started_at = std::time::Instant::now();
    let outcome = execute_linked_agentgrep(params, ctx, context_path.as_deref());
    let elapsed_ms = started_at.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;

    if let Some(ref path) = context_path {
        let _ = std::fs::remove_file(path);
    }

    match outcome {
        Ok(output) => {
            if elapsed_ms >= 2_000 {
                let request = summarize_agentgrep_request(params, ctx, context_path.as_deref());
                logging::warn(&format!(
                    "agentgrep slow mode={} elapsed_ms={} request={}",
                    params.mode, elapsed_ms, request
                ));
            }
            Ok(cap_line_lengths(output))
        }
        Err(err) => {
            let request = summarize_agentgrep_request(params, ctx, context_path.as_deref());
            let detail = err.to_string();
            let detail = util::truncate_str(detail.trim(), 600);
            logging::warn(&format!(
                "agentgrep failure mode={} elapsed_ms={} request={} error={}",
                params.mode, elapsed_ms, request, detail
            ));
            Err(anyhow::anyhow!(
                "agentgrep {} failed after {}ms: {}",
                params.mode,
                elapsed_ms,
                err
            ))
        }
    }
}

/// Longest rendered line, in bytes, the same bound the context renderer puts
/// on a body line. agentgrep's own renderers cut body lines but not every
/// label they print (a symbol named after a minified file's only line), so one
/// line of a generated file could otherwise fill the result.
const MAX_RENDERED_LINE_BYTES: usize = 240;

fn cap_line_lengths(mut output: ToolOutput) -> ToolOutput {
    if output
        .output
        .split('\n')
        .all(|line| line.len() <= MAX_RENDERED_LINE_BYTES)
    {
        return output;
    }
    let mut capped = String::with_capacity(output.output.len().min(1 << 20));
    for (index, line) in output.output.split('\n').enumerate() {
        if index > 0 {
            capped.push('\n');
        }
        if line.len() > MAX_RENDERED_LINE_BYTES {
            capped.push_str(util::truncate_str(line, MAX_RENDERED_LINE_BYTES));
            capped.push_str(" [line cut]");
        } else {
            capped.push_str(line);
        }
    }
    output.output = capped;
    output
}

fn execute_linked_agentgrep(
    params: &AgentGrepInput,
    ctx: &ToolContext,
    context_json_path: Option<&Path>,
) -> Result<ToolOutput> {
    let exact_file = exact_search_file_path(ctx, params.path.as_deref());
    match params.mode.as_str() {
        "grep" => {
            let (args, regex_note) = build_grep_args_with_note(params, ctx)?;
            let root = resolve_search_root(ctx, args.path.as_deref())?;
            let result = filter_grep_result_to_exact_file(
                run_grep(&root, &args).map_err(anyhow::Error::msg)?,
                exact_file.as_deref(),
            );
            // Bound the rendered matches by default. `find` and `outline` already
            // default to 5 files / 6 regions, but grep passed `None` straight
            // through, so one unscoped query over a repo containing large data
            // files rendered every match: a search for a common key across 2,027
            // benchmark transcripts produced 923k chars in a single call. The
            // header still reports the true total, so the caller sees that more
            // matches exist and can raise the cap deliberately.
            let max_regions = params.max_regions.unwrap_or(DEFAULT_GREP_MAX_REGIONS);
            let (before, after) = params.grep_context.bounded();
            let with_context = !args.paths_only && (before, after) != (0, 0);
            let rendered = if with_context {
                render_grep_context(&root, &result, max_regions, before, after)?
            } else {
                render_grep_output(&result, &args, Some(max_regions))
            };
            let rendered = match regex_note {
                Some(note) if with_context => format!("{}\n{rendered}", util::truncate_str(&note, 512)),
                Some(note) => format!("{note}\n{rendered}"),
                None => rendered,
            };
            Ok(ToolOutput::new(rendered).with_title("agentgrep grep"))
        }
        "find" => {
            let args = build_find_args(params, ctx)?;
            let root = resolve_search_root(ctx, args.path.as_deref())?;
            let result = filter_find_result_to_exact_file(run_find(&root, &args), exact_file.as_deref());
            Ok(ToolOutput::new(render_find_output(&result, &args)).with_title("agentgrep find"))
        }
        "outline" => {
            let args = build_outline_args(params, ctx, context_json_path)?;
            let root = resolve_search_root(ctx, args.path.as_deref())?;
            let result = run_outline(&root, &args).map_err(anyhow::Error::msg)?;
            Ok(ToolOutput::new(render_outline_output(&result)).with_title("agentgrep outline"))
        }
        "trace" | "smart" => {
            let (args, query) = build_smart_args_and_query(params, ctx, context_json_path)?;
            let root = resolve_search_root(ctx, args.path.as_deref())?;
            let result = filter_smart_result_to_exact_file(
                run_smart(&root, &query, &args).map_err(anyhow::Error::msg)?,
                exact_file.as_deref(),
            );
            Ok(ToolOutput::new(render_smart_output(&result, &args)).with_title(format!("agentgrep {}", params.mode)))
        }
        "locate" => {
            let query = params
                .query
                .as_deref()
                .filter(|query| !query.trim().is_empty())
                .ok_or_else(|| anyhow::anyhow!("locate requires a query describing the behavior to find"))?;
            let root = resolve_search_root(ctx, params.path.as_deref())?;
            let rendered = locate::run_locate(&root, query, params.max_regions, params.max_files)?;
            Ok(ToolOutput::new(rendered).with_title("agentgrep locate"))
        }
        _ => Err(anyhow::anyhow!(
            "Unsupported agentgrep mode: {}. Use grep, find, outline, trace, or locate.",
            params.mode
        )),
    }
}

fn render_grep_context(
    root: &Path,
    result: &GrepResult,
    max_regions: usize,
    before: usize,
    after: usize,
) -> Result<String> {
    use std::fmt::Write as _;
    use std::io::Read as _;

    const FILE_BYTES: usize = 2 * 1024 * 1024;
    const OMITTED: &str = "\n[More grep results omitted: output limit reached.]";
    let mut read_bytes_left = FILE_BYTES * 4;
    let mut out = String::with_capacity((result.total_matches.min(64) * 96).saturating_add(128));
    write!(
        out,
        "query: {}\nmatches: {} in {} files",
        util::truncate_str(&result.query, 1024),
        result.total_matches,
        result.total_files
    )?;
    let mut displayed = 0;
    // Leave room for the regex fallback note and a truncation notice.
    let out_limit = super::artifacts::GENERIC_CONDENSE_BUDGET_BYTES - 513 - OMITTED.len();
    let mut file_bytes = Vec::new();
    let mut selected: Vec<(usize, Option<&str>)> = Vec::new();
    for file in &result.files {
        let count = file
            .matches
            .len()
            .min(max_regions.saturating_sub(displayed))
            .min(DEFAULT_GREP_MAX_REGIONS);
        if count == 0 {
            break;
        }
        if out.len() + 1100 > out_limit {
            out.push_str(OMITTED);
            return Ok(out);
        }

        // The join allocates, so it is built only on the route that reads the
        // file; a match already carrying its own line text needs no path at all.
        let has_text = if file.path_bytes.is_none() && read_bytes_left != 0 {
            let path = root.join(&file.path);
            let bytes_limit = read_bytes_left.min(FILE_BYTES);
            file_bytes.clear();
            if let Ok(opened) = std::fs::File::open(&path)
                && let Ok(meta) = opened.metadata()
                && meta.is_file()
            {
                let reserve = (meta.len().min(bytes_limit as u64) as usize).saturating_add(1);
                file_bytes.reserve(reserve);
                let read = opened.take(bytes_limit as u64).read_to_end(&mut file_bytes);
                read_bytes_left -= file_bytes.len();
                read.is_ok() && file_bytes.len() < bytes_limit && !file_bytes.contains(&0)
            } else {
                false
            }
        } else {
            false
        };
        selected.clear();
        for matched in &file.matches[..count] {
            if has_text {
                let first = matched.line_number.saturating_sub(before).max(1);
                let last = matched.line_number.saturating_add(after);
                for line in first..=last {
                    selected.push((line, None));
                }
            }
            selected.push((matched.line_number, Some(matched.line_text.as_str())));
        }
        selected.sort_by_key(|&(line, _)| line);
        selected.dedup_by(|later, earlier| {
            if later.0 == earlier.0 {
                if later.1.is_some() {
                    earlier.1 = later.1;
                }
                true
            } else {
                false
            }
        });

        let source = has_text.then(|| String::from_utf8_lossy(&file_bytes));
        let mut lines = source.as_deref().unwrap_or("").lines();
        let mut previous = 0;
        out.push_str("\n\n");
        out.push_str(util::truncate_str(&file.path, 1024));
        if source.is_none() {
            out.push_str("\n  [Context unavailable within the file-read budget.]");
        }
        for &(line, matched_text) in &selected {
            let source_line = lines.nth(line - previous - 1);
            previous = line;
            let (marker, text) = match (matched_text, source_line) {
                (Some(text), _) => ('@', text),
                (None, Some(text)) => (' ', text),
                (None, None) => continue,
            };
            let text = util::truncate_str(text, 240);
            if out.len() + text.len() + 32 > out_limit {
                out.push_str(OMITTED);
                return Ok(out);
            }
            write!(out, "\n  {marker} {line} {text}")?;
            displayed += usize::from(matched_text.is_some());
        }
    }
    if displayed < result.total_matches {
        write!(out, "\n\n... {} more matches omitted", result.total_matches - displayed)?;
    }
    Ok(out)
}

fn resolve_path_arg(ctx: &ToolContext, path: &str) -> PathBuf {
    ctx.resolve_path(Path::new(path))
}

fn exact_search_file_path(ctx: &ToolContext, path: Option<&str>) -> Option<String> {
    let path = path?;
    let resolved = resolve_path_arg(ctx, path);
    if !resolved.is_file() {
        return None;
    }
    resolved.file_name().map(|name| name.to_string_lossy().into_owned())
}

fn filter_grep_result_to_exact_file(mut result: GrepResult, exact_file: Option<&str>) -> GrepResult {
    let Some(exact_file) = exact_file else {
        return result;
    };

    result.files.retain(|file| file.path == exact_file);
    result.total_files = result.files.len();
    result.total_matches = result.files.iter().map(|file| file.matches.len()).sum();
    result
}

fn filter_find_result_to_exact_file(mut result: FindResult, exact_file: Option<&str>) -> FindResult {
    let Some(exact_file) = exact_file else {
        return result;
    };

    result.files.retain(|file| file.path == exact_file);
    result
}

fn filter_smart_result_to_exact_file(mut result: SmartResult, exact_file: Option<&str>) -> SmartResult {
    let Some(exact_file) = exact_file else {
        return result;
    };

    result.files.retain(|file| file.path == exact_file);
    result.summary.total_files = result.files.len();
    result.summary.total_regions = result.files.iter().map(|file| file.regions.len()).sum();
    result.summary.best_file = result.files.first().map(|file| file.path.clone());
    result
}

fn normalized_agentgrep_glob(glob: Option<&str>) -> Option<&str> {
    let glob = glob?.trim();
    if glob.is_empty() {
        return None;
    }

    if is_match_all_glob(glob) {
        return None;
    }

    Some(glob)
}

fn normalized_agentgrep_glob_owned(glob: Option<&str>) -> Option<String> {
    normalized_agentgrep_glob(glob).map(ToOwned::to_owned)
}

fn is_match_all_glob(glob: &str) -> bool {
    matches!(glob, "*" | "**" | "**/*" | "./*" | "./**" | "./**/*")
}

#[cfg(test)]
#[path = "agentgrep_tests.rs"]
mod tests;
