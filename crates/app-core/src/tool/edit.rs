use super::read_state::EditEvidence;
use super::{Tool, ToolContext, ToolOutput};
use crate::bus::{FileOp, FileTouch};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use similar::ChangeTag;
use std::path::Path;

/// `edit`'s description in replace mode.
const REPLACE_DESCRIPTION: &str = "Edit a file by exact replacement. All edits apply or none do.";
pub struct EditTool;

impl EditTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditInput {
    #[serde(default)]
    intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    file_path: String,
    #[serde(default, deserialize_with = "super::serde_coerce::opt_list_or_its_text")]
    edits: Option<Vec<EditOperation>>,
    #[serde(default)]
    old_string: Option<String>,
    #[serde(default)]
    new_string: Option<String>,
    #[serde(default, deserialize_with = "super::serde_coerce::bool_from_string_or_bool")]
    replace_all: bool,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct EditOperation {
    old_string: String,
    new_string: String,
    #[serde(default, deserialize_with = "super::serde_coerce::bool_from_string_or_bool")]
    replace_all: bool,
}

impl EditInput {
    /// Accept either the `edits` array or the single-edit shorthand, never both.
    fn operations(&self) -> Result<Vec<EditOperation>> {
        // A client that fills every field sends `""` for the shorthand next to
        // `edits`; empty shorthand beside an `edits` array is no shorthand.
        let filled = |value: &Option<String>| value.as_deref().is_some_and(|text| !text.is_empty());
        let single = match &self.edits {
            Some(_) => filled(&self.old_string) || filled(&self.new_string),
            None => self.old_string.is_some() || self.new_string.is_some(),
        };
        match (&self.edits, single) {
            (Some(_), true) => Err(anyhow::anyhow!(
                "Use either `edits` or `old_string`/`new_string`, not both."
            )),
            (Some(edits), false) if edits.is_empty() => Err(anyhow::anyhow!("`edits` must contain at least one edit.")),
            (Some(edits), false) => Ok(edits.clone()),
            (None, true) => Ok(vec![EditOperation {
                old_string: self
                    .old_string
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("`old_string` is required with `new_string`."))?,
                new_string: self
                    .new_string
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("`new_string` is required with `old_string`."))?,
                replace_all: self.replace_all,
            }]),
            (None, false) => Err(anyhow::anyhow!(
                "Provide `edits` (array of old_string/new_string) or `old_string` and `new_string`."
            )),
        }
    }
}

#[derive(Debug)]
struct AppliedEdit {
    occurrences: usize,
    start_line: usize,
    /// Set when the edit was placed by the fuzzy ladder rather than an exact
    /// match, so the result says so instead of looking like an exact hit.
    note: Option<String>,
}

fn scan_matches(content: &str, needle: &str, replace_all: bool) -> std::result::Result<Vec<usize>, usize> {
    let mut iter = content.match_indices(needle).map(|(offset, _)| offset);
    if replace_all {
        Ok(iter.collect())
    } else {
        let Some(first) = iter.next() else {
            return Ok(Vec::new());
        };
        match iter.next() {
            None => Ok(vec![first]),
            Some(_) => Err(2 + iter.count()),
        }
    }
}

fn apply_at_offsets(
    content: &mut String,
    file_path: &str,
    old_len: usize,
    new_string: &str,
    offsets: &[usize],
    evidence: Option<&mut EditEvidence>,
) -> Result<()> {
    if let Some(evidence) = evidence {
        for &start in offsets.iter().rev() {
            evidence.replace(content, file_path, start, start + old_len, new_string)?;
        }
    }
    if let [first] = offsets {
        content.replace_range(*first..*first + old_len, new_string);
    } else if new_string.len() == old_len {
        for &start in offsets {
            content.replace_range(start..start + old_len, new_string);
        }
    } else {
        let net = (content.len() as isize + offsets.len() as isize * (new_string.len() as isize - old_len as isize))
            .max(0) as usize;
        let mut rebuilt = String::with_capacity(net);
        let mut cursor = 0;
        for &start in offsets {
            rebuilt.push_str(&content[cursor..start]);
            rebuilt.push_str(new_string);
            cursor = start + old_len;
        }
        rebuilt.push_str(&content[cursor..]);
        *content = rebuilt;
    }
    Ok(())
}

/// Apply every edit in order to an in-memory copy. Any failure aborts the whole
/// call so the file is never left half-edited.
fn apply_edits(
    original: &str,
    edits: &[EditOperation],
    file_path: &str,
    fuzzy: bool,
    mut evidence: Option<EditEvidence>,
) -> Result<(String, Vec<AppliedEdit>)> {
    let mut content = original.to_string();
    let mut applied = Vec::with_capacity(edits.len());
    let mut failures = Vec::new();
    let label = |index: usize| {
        if edits.len() == 1 {
            String::new()
        } else {
            format!("Edit {}: ", index + 1)
        }
    };

    for (index, edit) in edits.iter().enumerate() {
        if edit.old_string == edit.new_string {
            failures.push(format!("{}old_string and new_string must be different", label(index)));
            continue;
        }
        if edit.old_string.is_empty() {
            failures.push(format!("{}old_string must not be empty", label(index)));
            continue;
        }
        // Try exact text first, then CRLF adaptation (a model writes `\n` even
        // where the file uses `\r\n`), and only if neither matches try the NFD
        // spelling a macOS program may have stored on disk.
        let mut scan = scan_matches(&content, &edit.old_string, edit.replace_all);
        let mut adapted_strings: Option<(String, String)> = None;
        let try_crlf = |old: &str, new: &str| -> Option<(Result<Vec<usize>, usize>, String, String)> {
            if !old.contains('\n') || old.contains('\r') || !content.contains("\r\n") {
                return None;
            }
            let crlf_old = old.replace('\n', "\r\n");
            let crlf_scan = scan_matches(&content, &crlf_old, edit.replace_all);
            if matches!(&crlf_scan, Ok(offsets) if offsets.is_empty()) {
                return None;
            }
            let crlf_new = new.replace("\r\n", "\n").replace('\n', "\r\n");
            Some((crlf_scan, crlf_old, crlf_new))
        };
        if matches!(&scan, Ok(offsets) if offsets.is_empty())
            && let Some((crlf_scan, crlf_old, crlf_new)) = try_crlf(&edit.old_string, &edit.new_string)
        {
            scan = crlf_scan;
            adapted_strings = Some((crlf_old, crlf_new));
        }
        if matches!(&scan, Ok(offsets) if offsets.is_empty())
            && !edit.old_string.is_ascii()
            && horon_agent_core::names::has_pieces(&content)
        {
            let nfd_old = horon_agent_core::names::in_pieces(&edit.old_string);
            if nfd_old != edit.old_string {
                let nfd_new = horon_agent_core::names::in_pieces(&edit.new_string);
                let nfd_scan = scan_matches(&content, &nfd_old, edit.replace_all);
                if !matches!(&nfd_scan, Ok(offsets) if offsets.is_empty()) {
                    scan = nfd_scan;
                    adapted_strings = Some((nfd_old, nfd_new));
                } else if let Some((crlf_scan, crlf_old, crlf_new)) = try_crlf(&nfd_old, &nfd_new) {
                    scan = crlf_scan;
                    adapted_strings = Some((crlf_old, crlf_new));
                }
            }
        }
        let (old_string, new_string) = match &adapted_strings {
            Some((old, new)) => (old.as_str(), new.as_str()),
            None => (edit.old_string.as_str(), edit.new_string.as_str()),
        };
        let new_string = &*super::file_write::in_line_endings_of(&content, new_string);
        let offsets = match scan {
            Ok(offsets) if offsets.is_empty() => match closest_match(&content, old_string) {
                Some(found) if fuzzy && found.unique => {
                    let matched_text = &content[found.start_byte..found.end_byte];
                    let replacement = reindent(new_string, old_string, matched_text);
                    let replacement = if horon_agent_core::names::has_pieces(matched_text) {
                        horon_agent_core::names::in_pieces(&replacement)
                    } else {
                        replacement
                    };
                    if let Some(evidence) = evidence.as_mut() {
                        evidence.replace(&content, file_path, found.start_byte, found.end_byte, &replacement)?;
                    }
                    content.replace_range(found.start_byte..found.end_byte, &replacement);
                    applied.push(AppliedEdit {
                        occurrences: 1,
                        start_line: found.line,
                        note: Some(format!(
                            " (applied via fuzzy match, {:.0}% similar, at line {})",
                            found.similarity * 100.0,
                            found.line
                        )),
                    });
                    continue;
                }
                found => {
                    failures.push(format!(
                        "{}{}",
                        label(index),
                        fuzzy_miss_message(&content, file_path, found.as_ref(), fuzzy)
                    ));
                    continue;
                }
            },
            Err(occurrences) => {
                failures.push(format!(
                    "{}old_string found {occurrences} times. Either:\n\
                     1. Provide more context to make it unique, or\n\
                     2. Set replace_all: true to replace all occurrences",
                    label(index)
                ));
                continue;
            }
            Ok(offsets) => offsets,
        };
        let start_line = line_number_at(&content, offsets[0]);
        let occurrences = offsets.len();
        apply_at_offsets(
            &mut content,
            file_path,
            old_string.len(),
            new_string,
            &offsets,
            evidence.as_mut(),
        )?;
        applied.push(AppliedEdit {
            occurrences,
            start_line,
            note: None,
        });
    }

    if failures.is_empty() {
        return Ok((content, applied));
    }
    if edits.len() == 1 {
        return Err(anyhow::anyhow!(failures.remove(0)));
    }
    Err(anyhow::anyhow!(
        "No changes written to {file_path}. {} of {} edits failed:\n{}\n\
         Edits apply in order, so later edits see the result of earlier ones.",
        failures.len(),
        edits.len(),
        failures
            .iter()
            .map(|failure| format!("  ✗ {failure}"))
            .collect::<Vec<_>>()
            .join("\n")
    ))
}

#[async_trait]
impl Tool for EditTool {
    fn name(&self) -> &str {
        "edit"
    }

    fn description(&self) -> &str {
        match super::edit_form::configured_mode() {
            crate::config::EditMode::Hashline => super::hashline_edit::DESCRIPTION,
            crate::config::EditMode::Replace => REPLACE_DESCRIPTION,
        }
    }

    fn parameters_schema(&self) -> Value {
        match super::edit_form::configured_mode() {
            crate::config::EditMode::Hashline => super::hashline_edit::parameters_schema(),
            crate::config::EditMode::Replace => replace_parameters_schema(),
        }
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        super::path_policy::enforce("edit", &input, &ctx)?;
        match super::edit_form::call_form(&input)? {
            crate::config::EditMode::Hashline => super::hashline_edit::execute(input, ctx).await,
            crate::config::EditMode::Replace => execute_replace(input, ctx).await,
        }
    }
}

/// `edit`'s parameters in replace mode.
fn replace_parameters_schema() -> Value {
    json!({
        "type": "object",
        "required": ["file_path"],
        "properties": {
            "intent": super::intent_schema_property(),
            "file_path": {
                "type": "string",
                "description": "File path."
            },
            "edits": {
                "type": "array",
                "description": "Replacements applied in order. Each old_string must match exactly once unless replace_all is set.",
                "minItems": 1,
                "items": {
                    "type": "object",
                    "required": ["old_string", "new_string"],
                    "properties": {
                        "old_string": {"type": "string", "description": "Exact text to replace."},
                        "new_string": {"type": "string", "description": "Replacement text."},
                        "replace_all": {"type": "boolean", "description": "Replace every match."}
                    }
                }
            },
            "old_string": {
                "type": "string",
                "description": "Single-edit shorthand: exact text to replace. Omit when using edits."
            },
            "new_string": {
                "type": "string",
                "description": "Single-edit shorthand: replacement text."
            },
            "replace_all": {
                "type": "boolean",
                "description": "Single-edit shorthand: replace every match."
            }
        }
    })
}

/// Take the line numbers off an `old_string` copied from a listing, and count
/// the lines it had them on.
///
/// `read` puts `N#tag:` before each line, and other agents `N` and a tab or an
/// arrow. Text with the numbers is never in the file, unless the file is such a
/// listing itself, and then it is left alone.
fn strip_copied_line_numbers(edit: &mut EditOperation, content: &str) -> usize {
    if !edit
        .old_string
        .trim_start()
        .starts_with(|first: char| first.is_ascii_digit())
        || contains_or_crlf(content, &edit.old_string)
    {
        return 0;
    }
    let (stripped, count) = super::write::strip_hashline_prefixes(&edit.old_string);
    if count > 0 {
        edit.old_string = stripped.into_owned();
        return count;
    }
    let Some((sep, old_string)) =
        without_numbers(&edit.old_string, None).filter(|(_, text)| matches_at_line_start(content, text.as_str()))
    else {
        return 0;
    };
    let count = old_string.split('\n').filter(|line| !line.trim().is_empty()).count();
    edit.old_string = old_string;
    if let Some((_, new_string)) = without_numbers(&edit.new_string, Some(sep)) {
        edit.new_string = new_string;
    }
    count
}

fn contains_or_crlf(content: &str, needle: &str) -> bool {
    content.contains(needle)
        || (!needle.contains('\r') && content.contains("\r\n") && content.contains(&needle.replace('\n', "\r\n")))
}

fn matches_at_line_start(content: &str, needle: &str) -> bool {
    let at_start = |haystack: &str, pat: &str| {
        !pat.is_empty()
            && haystack
                .match_indices(pat)
                .any(|(at, _)| at == 0 || haystack.as_bytes()[at - 1] == b'\n' || haystack[..at] == *"\u{feff}")
    };
    at_start(content, needle)
        || (!needle.contains('\r') && content.contains("\r\n") && at_start(content, &needle.replace('\n', "\r\n")))
}

/// `text` without the number, and the single separator (`\t` or `→`) after it,
/// that starts every non-blank line. `None` when any line has none or mixes separators.
fn without_numbers(text: &str, expected_sep: Option<char>) -> Option<(char, String)> {
    let mut sep = expected_sep;
    let mut lines = Vec::new();
    for line in text.split('\n') {
        if line.trim().is_empty() {
            lines.push(line);
            continue;
        }
        let trimmed = line.trim_start();
        let rest = trimmed.trim_start_matches(|digit: char| digit.is_ascii_digit());
        if rest.len() == trimmed.len() {
            return None;
        }
        let found = rest.chars().next().filter(|ch| matches!(ch, '\t' | '→'))?;
        if let Some(prev) = sep
            && prev != found
        {
            return None;
        }
        sep = Some(found);
        lines.push(&rest[found.len_utf8()..]);
    }
    Some((sep?, lines.join("\n")))
}

/// An edit of nothing into something is how other agents make a file.
fn no_file_to_edit(requested: &str, path: &Path, edits: &[EditOperation], ctx: Option<&ToolContext>) -> anyhow::Error {
    if edits.iter().all(|edit| edit.old_string.is_empty()) {
        return anyhow::anyhow!("File not found: {requested}. Use write to create it.");
    }
    match ctx {
        Some(ctx) => super::read::file_not_found(requested, path, Vec::new(), ctx),
        None => anyhow::anyhow!("File not found: {requested}"),
    }
}

/// Apply one replace-grammar call. The caller has already run the path policy.
async fn execute_replace(input: Value, ctx: ToolContext) -> Result<ToolOutput> {
    let params: EditInput = serde_json::from_value(input)?;
    let mut edits = params.operations()?;
    let mut stripped_prefix_lines = 0usize;
    for edit in &mut edits {
        let (stripped, count) = super::write::strip_hashline_prefixes(&edit.new_string);
        if count > 0 {
            edit.new_string = stripped.into_owned();
            stripped_prefix_lines += count;
        }
    }
    let path = ctx.resolve_path(Path::new(&params.file_path));

    let _lock = super::file_lock::lock(&path).await;
    let (content, from_local_disk) = match super::client_fs::read_text(&path, &ctx).await? {
        super::client_fs::TextRead::Client(text) => (text, false),
        super::client_fs::TextRead::NotFound => {
            return Err(no_file_to_edit(&params.file_path, &path, &edits, None));
        }
        super::client_fs::TextRead::Local => match super::file_write::read_regular_text(&path).await {
            Ok(text) => (text, true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(no_file_to_edit(&params.file_path, &path, &edits, Some(&ctx)));
            }
            Err(err) => return Err(super::file_write::unreadable_text(&params.file_path, &err)),
        },
    };
    if let Some(refusal) = super::generated_guard::refusal(&path, &params.file_path) {
        return Err(anyhow::anyhow!(refusal));
    }
    let (content, notebook) = super::notebook::open(&path, content);
    for edit in &mut edits {
        stripped_prefix_lines += strip_copied_line_numbers(edit, &content);
    }

    let tools = &crate::config::config().tools;
    let touches_bom = edits.iter().any(|edit| edit.old_string.contains('\u{feff}'));
    let (mark, editable) = if touches_bom {
        ("", content.as_str())
    } else {
        super::file_write::split_byte_order_mark(&content)
    };
    let evidence = tools
        .enforce_seen_line_guard
        .then(|| EditEvidence::for_text(&ctx.session_id, &path, editable));
    let (mut new_content, applied) = apply_edits(editable, &edits, &params.file_path, tools.edit_fuzzy, evidence)?;
    if !mark.is_empty() {
        new_content.insert_str(0, mark);
    }

    let file_content = super::notebook::file_content(notebook.as_ref(), &new_content)?;
    let wrote_to_client = super::client_fs::write_text(&path, &file_content, &ctx).await?;
    if !wrote_to_client {
        let before = if from_local_disk {
            super::undo::bytes(super::notebook::original(notebook.as_ref(), &content).as_bytes())
        } else {
            super::undo::capture(&path).await
        };
        let change = super::file_write::replace(&path, file_content.as_bytes(), Some(before)).await?;
        super::undo::record(&ctx, vec![change]);
    }
    let (unified_diff, stats) =
        super::file_diff::unified_with_stats(&params.file_path, &params.file_path, &content, &new_content);
    super::edit_stats::record_counts(&ctx, stats).await;

    let intent = params.intent.clone().filter(|value| !value.trim().is_empty());

    let mut body = if let [edit] = edits.as_slice() {
        let applied = &applied[0];
        let diff = generate_diff(&edit.old_string, &edit.new_string, applied.start_line);
        let end_line = applied.start_line + edit.new_string.lines().count().saturating_sub(1);
        super::edit_diagnostics::publish(FileTouch {
            session_id: ctx.session_id.clone(),
            path: path.to_path_buf(),
            op: FileOp::Edit,
            intent,
            summary: Some(format!(
                "edited lines {}-{} ({} occurrence{})",
                applied.start_line,
                end_line,
                applied.occurrences,
                if applied.occurrences == 1 { "" } else { "s" }
            )),
            detail: super::file_diff::touch_preview(&diff),
        });
        let context = extract_context(&new_content, applied.start_line, end_line, 3);
        let note = applied.note.clone().unwrap_or_default();
        format!(
            "Edited {}: replaced {} occurrence(s){note}\n{}\n\nContext after edit (lines {}-{}):\n{}",
            params.file_path, applied.occurrences, diff, context.0, context.1, context.2
        )
    } else {
        let diff = generate_diff_summary(&content, &new_content);
        let replaced: usize = applied.iter().map(|edit| edit.occurrences).sum();
        super::edit_diagnostics::publish(FileTouch {
            session_id: ctx.session_id.clone(),
            path: path.to_path_buf(),
            op: FileOp::Edit,
            intent,
            summary: Some(format!(
                "applied {} edits ({replaced} replacement{})",
                edits.len(),
                if replaced == 1 { "" } else { "s" }
            )),
            detail: super::file_diff::touch_preview(&diff),
        });
        let mut body = format!("Edited {}: applied {} edits\n", params.file_path, edits.len());
        for (index, edit) in applied.iter().enumerate() {
            body.push_str(&format!(
                "  ✓ Edit {}: replaced {} occurrence{} at line {}{}\n",
                index + 1,
                edit.occurrences,
                if edit.occurrences == 1 { "" } else { "s" },
                edit.start_line,
                edit.note.clone().unwrap_or_default()
            ));
        }
        if !diff.is_empty() {
            body.push_str("\nDiff:\n");
            body.push_str(&diff);
        }
        body
    };
    if stripped_prefix_lines > 0 {
        body.push_str(&format!(
            "\n(Stripped read-output line prefixes from {stripped_prefix_lines} lines before writing.)"
        ));
    }
    if wrote_to_client {
        body.push_str("\n\nThe edit was applied through the ACP client's file buffer; the file on disk is unchanged.");
    } else {
        super::config_edit_notice::append_config_edit_notice(&mut body, &path, &content, &new_content);
        if let Some(extra) = super::nested_agents::inject_rules_for_path(&path, &ctx) {
            body.push_str(&extra);
        }
    }

    Ok(super::file_diff::attach_file_diffs(
        super::file_diff::attach(ToolOutput::new(body).with_title(params.file_path.clone()), unified_diff),
        vec![(path.clone(), Some(content), new_content)],
    ))
}

/// 1-based line number of `byte_offset` inside `content`.
fn line_number_at(content: &str, byte_offset: usize) -> usize {
    content.as_bytes()[..byte_offset]
        .iter()
        .filter(|&&byte| byte == b'\n')
        .count()
        + 1
}

/// Changed lines shown in a result. The model wrote them, so a long edit needs
/// only enough of them to be recognized.
const SHOWN_DIFF_LINES: usize = 30;

/// Lines of the edited region shown from each end when it is longer than both.
const SHOWN_CONTEXT_LINES: usize = 12;

/// Generate a compact diff: "42- old" / "42+ new"
fn generate_diff(old: &str, new: &str, start_line: usize) -> String {
    compact_diff(old, new, start_line, SHOWN_DIFF_LINES)
}

fn generate_diff_summary(old: &str, new: &str) -> String {
    compact_diff(old, new, 1, SHOWN_DIFF_LINES)
}

fn compact_diff(old: &str, new: &str, start_line: usize, max_lines: usize) -> String {
    let diff = super::file_diff::line_diff(old, new);
    let mut output = String::new();
    let mut lines_shown = 0usize;
    let mut old_line = start_line;
    let mut new_line = start_line;

    for change in diff.iter_all_changes() {
        let (prefix, line_num) = match change.tag() {
            ChangeTag::Equal => {
                old_line += 1;
                new_line += 1;
                continue;
            }
            ChangeTag::Delete => {
                old_line += 1;
                ("-", old_line - 1)
            }
            ChangeTag::Insert => {
                new_line += 1;
                ("+", new_line - 1)
            }
        };
        let content = change.value().trim();
        if content.is_empty() {
            continue;
        }
        if lines_shown >= max_lines {
            output.push_str("...\n");
            break;
        }
        output.push_str(&format!("{line_num}{prefix} {content}\n"));
        lines_shown += 1;
    }

    output.trim_end().to_string()
}

/// Extract lines around the edited region, returns (start_line, end_line, content)
fn extract_context(content: &str, edit_start: usize, edit_end: usize, padding: usize) -> (usize, usize, String) {
    let lines: Vec<&str> = content.lines().collect();
    let total_lines = lines.len();

    // Calculate range with padding (1-indexed to 0-indexed)
    let start = edit_start.saturating_sub(padding + 1);
    let end = (edit_end + padding).min(total_lines);

    let mut context_lines: Vec<String> = lines[start..end]
        .iter()
        .enumerate()
        .map(|(i, line)| format!("{:>4}│ {}", start + i + 1, line))
        .collect();
    let left_out = context_lines.len().saturating_sub(2 * SHOWN_CONTEXT_LINES);
    if left_out > 1 {
        let middle = SHOWN_CONTEXT_LINES..SHOWN_CONTEXT_LINES + left_out;
        context_lines.splice(middle, [format!("   … {left_out} more lines")]);
    }

    (start + 1, end, context_lines.join("\n"))
}

/// One candidate location for an `old_string` that did not match exactly.
struct FuzzyMatch {
    start_byte: usize,
    end_byte: usize,
    line: usize,
    similarity: f64,
    /// Exactly one location is at least as close as this one.
    unique: bool,
}

/// Similarity at or above which the fuzzy ladder accepts a window when
/// `[tools] edit_fuzzy` is on.
const FUZZY_THRESHOLD: f64 = 0.95;
/// Above this, the best window wins even if another window is close.
const FUZZY_DOMINANT: f64 = 0.97;
/// The runner-up must trail by at least this much for a dominant match.
const FUZZY_DOMINANCE_GAP: f64 = 0.08;

fn leading_depth(line: &str) -> usize {
    line.chars().take_while(|c| c.is_whitespace()).count()
}

/// Folds the punctuation agents commonly retype differently: curly quotes and
/// typographic dashes, plus runs of spaces or tabs.
fn normalize_typography(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_space = false;
    for character in line.chars() {
        if character == ' ' || character == '\t' {
            if !in_space {
                out.push(' ');
                in_space = true;
            }
            continue;
        }
        in_space = false;
        out.push(match character {
            '\u{201c}' | '\u{201d}' | '\u{201e}' | '\u{201f}' | '\u{ab}' | '\u{bb}' => '"',
            '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}' | '\u{b4}' => '\'',
            '\u{2010}' | '\u{2011}' | '\u{2012}' | '\u{2013}' | '\u{2014}' | '\u{2212}' => '-',
            other => other,
        });
    }
    out
}

fn fill_prefixed_chars(out: &mut Vec<char>, mut depth: usize, text: &str) {
    out.clear();
    loop {
        out.push(char::from(b'0' + (depth % 10) as u8));
        depth /= 10;
        if depth == 0 {
            break;
        }
    }
    out.reverse();
    out.push(':');
    out.extend(text.chars());
}

fn levenshtein_chars(a: &[char], b: &[char], previous: &mut Vec<usize>, current: &mut Vec<usize>) -> usize {
    if a == b {
        return 0;
    }
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    previous.clear();
    previous.extend(0..=b.len());
    current.resize(b.len() + 1, 0);
    for (i, left) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, right) in b.iter().enumerate() {
            let cost = usize::from(left != right);
            current[j + 1] = (previous[j + 1] + 1).min(current[j] + 1).min(previous[j] + cost);
        }
        std::mem::swap(previous, current);
    }
    previous[b.len()]
}

fn line_similarity(left: &[char], right: &[char], previous: &mut Vec<usize>, current: &mut Vec<usize>) -> f64 {
    let longest = left.len().max(right.len());
    if longest == 0 {
        return 1.0;
    }
    1.0 - (levenshtein_chars(left, right, previous, current) as f64 / longest as f64)
}

fn line_offsets(content: &str) -> Vec<(usize, usize, &str)> {
    let mut lines = Vec::new();
    let mut offset = 0usize;
    for chunk in content.split_inclusive('\n') {
        let text = chunk.strip_suffix('\n').unwrap_or(chunk);
        let text = text.strip_suffix('\r').unwrap_or(text);
        lines.push((offset, offset + text.len(), text));
        offset += chunk.len();
    }
    if lines.is_empty() && !content.is_empty() {
        lines.push((0, content.len(), content));
    }
    lines
}

/// Finds the window in `content` closest to `old_string`.
///
/// The ladder runs from cheapest to most permissive comparison: exact after
/// trailing-whitespace trim, exact after full trim, exact after punctuation
/// normalization, then Levenshtein similarity. The first level with a match
/// decides, so a whitespace-only difference never reports a fuzzy percentage.
fn closest_match(content: &str, old_string: &str) -> Option<FuzzyMatch> {
    let old_lines: Vec<&str> = old_string.lines().collect();
    let window = old_lines.len();
    let lines = line_offsets(content);
    if window == 0 || lines.len() < window {
        return None;
    }
    let exact_hit = |hits: Vec<usize>| {
        let index = *hits.first()?;
        Some(FuzzyMatch {
            start_byte: lines[index].0,
            end_byte: lines[index + window - 1].1,
            line: index + 1,
            similarity: 1.0,
            unique: hits.len() == 1,
        })
    };
    let composed_lines: Vec<std::borrow::Cow<'_, str>> = lines
        .iter()
        .map(|(_, _, text)| horon_agent_core::names::composed(text))
        .collect();
    let composed_old: Vec<std::borrow::Cow<'_, str>> = old_lines
        .iter()
        .map(|old| horon_agent_core::names::composed(old))
        .collect();
    for compare in [
        |a: &str, b: &str| a.trim_end() == b.trim_end(),
        |a: &str, b: &str| a.trim() == b.trim(),
    ] {
        let hits: Vec<usize> = (0..=lines.len() - window)
            .filter(|&i| {
                composed_lines[i..i + window]
                    .iter()
                    .zip(&composed_old)
                    .all(|(t, o)| compare(t, o))
            })
            .collect();
        if let Some(found) = exact_hit(hits) {
            return Some(found);
        }
    }

    let norm_lines: Vec<String> = composed_lines
        .iter()
        .map(|text| normalize_typography(text.trim()))
        .collect();
    let norm_old: Vec<String> = composed_old
        .iter()
        .map(|old| normalize_typography(old.trim()))
        .collect();
    let norm_hits: Vec<usize> = (0..=lines.len() - window)
        .filter(|&i| norm_lines[i..i + window] == norm_old[..])
        .collect();
    if let Some(found) = exact_hit(norm_hits) {
        return Some(found);
    }

    let line_depths: Vec<usize> = lines.iter().map(|(_, _, text)| leading_depth(text)).collect();
    let old_prefixed: Vec<Vec<char>> = old_lines
        .iter()
        .zip(&norm_old)
        .map(|(old, norm)| {
            let mut chars = Vec::with_capacity(norm.len() + 6);
            fill_prefixed_chars(&mut chars, leading_depth(old), norm);
            chars
        })
        .collect();

    let mut left_chars = Vec::new();
    let mut previous = Vec::new();
    let mut current = Vec::new();
    let mut scored: Vec<(usize, f64)> = Vec::with_capacity(lines.len() - window + 1);
    for index in 0..=lines.len() - window {
        let base = line_depths[index];
        let mut total = 0.0;
        for (offset, right_chars) in old_prefixed.iter().enumerate() {
            fill_prefixed_chars(
                &mut left_chars,
                line_depths[index + offset].saturating_sub(base),
                &norm_lines[index + offset],
            );
            total += line_similarity(&left_chars, right_chars, &mut previous, &mut current);
        }
        scored.push((index, total / window as f64));
    }
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    let (index, best) = *scored.first()?;
    let runner_up = scored.get(1).map(|(_, score)| *score).unwrap_or(0.0);
    let close = scored.iter().filter(|(_, score)| *score >= FUZZY_THRESHOLD).count();
    let unique =
        best >= FUZZY_THRESHOLD && (close == 1 || (best >= FUZZY_DOMINANT && best - runner_up >= FUZZY_DOMINANCE_GAP));
    Some(FuzzyMatch {
        start_byte: lines[index].0,
        end_byte: lines[index + window - 1].1,
        line: index + 1,
        similarity: best.max(0.0),
        unique,
    })
}

/// Shifts `new_string` to the indentation of the text it replaces.
fn reindent(new_string: &str, old_string: &str, matched_text: &str) -> String {
    let first_line = old_string.lines().next().unwrap_or("");
    let from_indent: String = first_line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    let to_line = matched_text.lines().next().unwrap_or("");
    let to_indent: String = to_line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    if from_indent == to_indent {
        return new_string.to_string();
    }
    let from_depth = from_indent.chars().count() as i64;
    let to_depth = to_indent.chars().count() as i64;
    let delta = to_depth - from_depth;
    let mut out = String::with_capacity(new_string.len());
    for (index, line) in new_string.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        if line.trim().is_empty() {
            out.push_str(line);
            continue;
        }
        if !from_indent.is_empty() && line.starts_with(&from_indent) {
            out.push_str(&to_indent);
            out.push_str(&line[from_indent.len()..]);
        } else if delta > 0 {
            out.push_str(&to_indent);
            out.push_str(line);
        } else if delta < 0 {
            let strip = (-delta) as usize;
            let removable = line.chars().take_while(|c| *c == ' ' || *c == '\t').count();
            let keep = line
                .char_indices()
                .nth(removable.min(strip))
                .map_or(line.len(), |(idx, _)| idx);
            out.push_str(&line[keep..]);
        } else {
            out.push_str(line);
        }
    }
    out
}

/// The miss message: the closest window, then how to accept it when it is a
/// unique match.
fn fuzzy_miss_message(content: &str, file_path: &str, found: Option<&FuzzyMatch>, fuzzy: bool) -> String {
    let Some(found) = found else {
        return format!("old_string not found in {file_path}. Use the read tool to see the current file contents.");
    };
    let matched = &content[found.start_byte..found.end_byte];
    let mut message = format!(
        "old_string not found in {file_path}.\n\nClosest match ({:.0}% similar) at line {}:\n",
        found.similarity * 100.0,
        found.line
    );
    for line in matched.lines().take(5) {
        message.push_str(&format!("  | {line}\n"));
    }
    if found.unique && !fuzzy {
        message.push_str("Fuzzy matching is off; enable [tools] edit_fuzzy to accept close matches.");
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(old: &str, new: &str) -> EditOperation {
        EditOperation {
            old_string: old.into(),
            new_string: new.into(),
            replace_all: false,
        }
    }

    #[test]
    fn edits_and_flags_sent_as_text_are_understood() {
        let read = |input: Value| serde_json::from_value::<EditInput>(input).map_err(|error| error.to_string());
        let one = json!({"old_string": "a", "new_string": "b", "replace_all": "true"});
        for edits in [
            json!([one]),
            one.clone(),
            json!(json!([one]).to_string()),
            json!(one.to_string()),
        ] {
            let edits = read(json!({"file_path": "x", "edits": edits})).unwrap().edits.unwrap();
            assert!(edits.len() == 1 && edits[0].new_string == "b" && edits[0].replace_all);
        }
        assert!(read(json!({"file_path": "x", "edits": null})).unwrap().edits.is_none());
        assert!(read(json!({"file_path": "x", "edits": "   "})).unwrap().edits.is_none());
        assert!(
            read(json!({"file_path": "x", "old_string": "a", "new_string": "b", "replace_all": "true"}))
                .unwrap()
                .replace_all
        );
        let error = read(json!({"file_path": "x", "edits": "old to new"})).err().unwrap();
        assert!(error.contains("expected a sequence"), "{error}");
    }

    #[test]
    fn line_numbers_copied_from_a_listing_are_taken_off() {
        let content = "fn a() {\n    b(1);\n\n    c(2);\n}\n";
        let settle = |old: &str, new: &str| {
            let mut edit = op(old, new);
            let count = strip_copied_line_numbers(&mut edit, content);
            (edit.old_string, edit.new_string, count)
        };
        let plain = ("    b(1);\n\n    c(2);".to_string(), "    d();".to_string(), 2);
        assert_eq!(settle("     2→    b(1);\n\n     4→    c(2);", "    d();"), plain);
        assert_eq!(settle("2\t    b(1);\n\n4\t    c(2);", "2\t    d();"), plain);
        let own = settle("     2#c680:    b(1);\n     3#0d91:\n     4#ab12:    c(2);", "    d();");
        assert_eq!(own, ("    b(1);\n\n    c(2);".to_string(), "    d();".to_string(), 3));

        for other in ["2→    zzz();", "    b(1);", "2 b(1);"] {
            assert_eq!(settle(other, "x"), (other.to_string(), "x".to_string(), 0));
        }
        let table = "1\tone\n2\ttwo\n";
        let mut edit = op("2\ttwo", "2\tzwei");
        assert_eq!(
            strip_copied_line_numbers(&mut edit, table),
            0,
            "a file of numbers and tabs"
        );
        assert_eq!(edit.new_string, "2\tzwei");

        // Mid-line substring in a TSV file must not match and silently corrupt another row.
        let tsv = "10\tapple\n20\tbanana\n";
        let mut wrong_row = op("1\tapple", "1\tpear");
        assert_eq!(strip_copied_line_numbers(&mut wrong_row, tsv), 0);
        assert_eq!(wrong_row.old_string, "1\tapple");
        assert_eq!(wrong_row.new_string, "1\tpear");

        // Blank numbered lines must not match a trailing newline after non-empty text.
        let mut blank_nums = op("3\t\n4\t", "x");
        assert_eq!(strip_copied_line_numbers(&mut blank_nums, "fn a() {}\n"), 0);
        assert_eq!(blank_nums.old_string, "3\t\n4\t");

        // An arrow-prefixed old_string must not strip real TSV tabs from new_string.
        let mut arrow_to_tsv = op("2→    b(1);", "2\t    d();");
        assert_eq!(strip_copied_line_numbers(&mut arrow_to_tsv, content), 1);
        assert_eq!(arrow_to_tsv.old_string, "    b(1);");
        assert_eq!(arrow_to_tsv.new_string, "2\t    d();");

        // CRLF files: multi-line copied numbers strip cleanly, while literal CRLF listings stay intact.
        let crlf = "fn a() {\r\n    b(1);\r\n    c(2);\r\n}\r\n";
        let mut crlf_edit = op("2\t    b(1);\n3\t    c(2);", "2\t    d();");
        assert_eq!(strip_copied_line_numbers(&mut crlf_edit, crlf), 2);
        assert_eq!(crlf_edit.old_string, "    b(1);\n    c(2);");
        assert_eq!(crlf_edit.new_string, "    d();");

        let crlf_listing = "    2#c680:    b(1);\r\n    3#ab12:    c(2);\r\n";
        let mut literal_crlf = op("    2#c680:    b(1);\n    3#ab12:    c(2);", "    2#c680:    d();");
        assert_eq!(strip_copied_line_numbers(&mut literal_crlf, crlf_listing), 0);
        assert_eq!(literal_crlf.old_string, "    2#c680:    b(1);\n    3#ab12:    c(2);");
    }

    #[test]
    fn an_edit_of_no_file_names_what_makes_one_or_the_file_meant() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("main.rs"), "x").unwrap();
        std::fs::write(folder.path().join(".env"), "SECRET=1").unwrap();
        let ctx = ToolContext {
            session_id: "test-edit".to_string(),
            message_id: "msg".to_string(),
            tool_call_id: "call".to_string(),
            working_dir: Some(folder.path().to_path_buf()),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: crate::tool::ToolExecutionMode::Direct,
        };
        let error = |requested: &str, old: &str| {
            let edit = EditOperation {
                old_string: old.to_string(),
                new_string: "y".to_string(),
                replace_all: false,
            };
            no_file_to_edit(requested, &folder.path().join(requested), &[edit], Some(&ctx)).to_string()
        };
        assert!(error("Main.rs", "").contains("Use write to create it"));
        let suggested = error("Main.rs", "x");
        assert!(
            suggested.contains("Did you mean: main.rs") && !suggested.contains(&folder.path().display().to_string()),
            "{suggested}"
        );
        // Denied siblings like `.env` must never leak through suggestions.
        let _policy = crate::tool::path_policy::register_session_path_policy(
            "test-edit",
            std::sync::Arc::new(|path| {
                path.file_name()
                    .is_some_and(|name| name == ".env")
                    .then(|| "denied".to_string())
            }),
        );
        let secret = error(".en", "x");
        assert!(!secret.contains(".env"), "{secret}");
    }

    #[test]
    fn apply_edits_is_all_or_nothing() {
        let error = apply_edits(
            "alpha\nbeta\ngamma\n",
            &[op("alpha", "a"), op("missing", "x"), op("gamma", "g")],
            "f.rs",
            false,
            None,
        )
        .err()
        .unwrap()
        .to_string();
        assert!(error.contains("No changes written to f.rs"), "{error}");
        assert!(error.contains("1 of 3 edits failed"), "{error}");
        assert!(error.contains("Edit 2: old_string not found"), "{error}");
    }

    #[test]
    fn an_edit_keeps_the_spelling_of_a_file_with_letters_in_pieces() {
        let pieces = horon_agent_core::names::in_pieces;
        let file = pieces("첫째 줄\n둘째 줄 안녕\n");
        let edited = apply_edits(&file, &[op("둘째 줄 안녕", "둘째 줄 반가워")], "f.txt", false, None);
        assert_eq!(edited.unwrap().0, pieces("첫째 줄\n둘째 줄 반가워\n"));

        // NFD + CRLF also matches and keeps both CRLF and NFD.
        let crlf_nfd = pieces("첫째 줄\r\n둘째 줄 안녕\r\n");
        let edited = apply_edits(
            &crlf_nfd,
            &[op("첫째 줄\n둘째 줄 안녕", "첫째 줄\n둘째 줄 반가워")],
            "f.txt",
            false,
            None,
        );
        assert_eq!(edited.unwrap().0, pieces("첫째 줄\r\n둘째 줄 반가워\r\n"));

        // An unrelated NFD comment or NFC singleton in a CRLF file must not break an NFC edit.
        let mixed_crlf = format!("// {}\r\n서울\r\n부산\r\n", pieces("café"));
        let edited = apply_edits(&mixed_crlf, &[op("서울\n부산", "대전\n대구")], "f.txt", false, None);
        assert_eq!(edited.unwrap().0, format!("// {}\r\n대전\r\n대구\r\n", pieces("café")));

        // Fuzzy edit on an NFC line inside a mixed file keeps NFC bytes, while an NFD miss
        // still reports the real NFD line as closest match instead of an unrelated short line.
        let mixed = format!(
            "// {}\n    let msg = \"안녕하세요\";\n    return msg;\n",
            pieces("café")
        );
        let fuzzy = apply_edits(
            &mixed,
            &[op(
                "let msg = \"안녕하세요\";\nreturn msg;",
                "let msg = \"반갑습니다\";\nreturn msg;",
            )],
            "f.rs",
            true,
            None,
        )
        .unwrap()
        .0;
        assert_eq!(
            fuzzy,
            format!(
                "// {}\n    let msg = \"반갑습니다\";\n    return msg;\n",
                pieces("café")
            )
        );

        let nfd_miss = format!("ab\n{}\n", pieces("안녕하세요 반갑습니다"));
        let err = apply_edits(&nfd_miss, &[op("안녕하세요 반가워요", "바꿈")], "f.txt", false, None)
            .expect_err("typo must fail")
            .to_string();
        assert!(
            err.contains("line 2"),
            "closest match should point to the NFD line: {err}"
        );
    }

    #[test]
    fn an_edit_keeps_the_line_endings_the_file_uses() {
        let apply = |text: &str| apply_edits(text, &[op("b", "B\nB2")], "f.rs", false, None).unwrap().0;
        assert_eq!(apply("a\r\nb\r\nc\r\n"), "a\r\nB\r\nB2\r\nc\r\n");
        assert_eq!(apply("a\nb\n"), "a\nB\nB2\n");
        assert_eq!(apply("a\r\nb\n"), "a\r\nB\nB2\n", "a mixed file is edited as written");
    }

    #[test]
    fn a_long_edit_is_shown_by_its_ends() {
        let text: String = (1..=200).map(|n| format!("line {n}\n")).collect();
        let (first, last, shown) = extract_context(&text, 10, 190, 3);
        assert_eq!((first, last), (7, 193));
        assert_eq!(shown.lines().count(), 2 * SHOWN_CONTEXT_LINES + 1, "{shown}");
        assert!(shown.contains("   … 163 more lines\n"), "{shown}");
        assert!(
            shown.starts_with("   7│ line 7\n") && shown.ends_with(" 193│ line 193"),
            "{shown}"
        );
        assert_eq!(extract_context(&text, 10, 28, 3).2.lines().count(), 25);
        assert_eq!(generate_diff("", &text, 1).lines().count(), SHOWN_DIFF_LINES + 1);
    }
}
