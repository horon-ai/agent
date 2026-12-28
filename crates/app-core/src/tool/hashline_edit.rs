//! The `hashline` grammar of `edit`: replace line spans named by the content
//! anchors `read` emits in hashline mode. `edit` routes a call here when it
//! names `ops`, `move_to`, or `delete`, whatever `[tools] edit_mode` says.
//!
//! Every anchor is checked against the file before anything is written, so one
//! stale anchor refuses the whole call and leaves the file untouched. The write
//! path is `edit`'s: per-path lock, one undo-journal mutation unit, and the same
//! file-touch bus event.
//!
//! A call may also name a file-level effect, `move_to` or `delete`, which is
//! applied after its line ops. Both run the path policy and the generated-file
//! guard on every path they touch, a move refuses an existing destination rather
//! than overwriting it, and the line ops plus the file-level effect share one
//! undo unit, so one `undo` restores the file and its old path.

use super::file_diff::touch_preview;
use super::{ToolContext, ToolOutput};
use crate::bus::{FileOp, FileTouch};
use anyhow::Result;
use horon_agent_edit_safety::{Tag, tag_for};
use serde::Deserialize;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::{LazyLock, Mutex};

/// Anchor rendered by `read` for a line cut at its length limit. It names no
/// content, so there is nothing to validate it against.
const TRUNCATED_TAG: &str = "----";

const TAG_LEN: usize = 4;

/// `edit`'s description in hashline mode.
pub(super) const DESCRIPTION: &str = "Edit lines named by `read` anchors. All ops apply or none do.";

/// The fields only the hashline grammar has; any of them selects it.
pub(super) const FIELDS: &[&str] = &["ops", "move_to", "delete"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HashlineEditInput {
    #[serde(default)]
    intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    file_path: String,
    #[serde(default)]
    ops: Vec<HashlineOp>,
    /// Move the file (after any line ops) to this path, then remove the source.
    /// `""` is read as omitted: a client that fills every field sends it for
    /// a call that moves nothing.
    #[serde(default, deserialize_with = "super::serde_coerce::opt_string_empty_as_none")]
    move_to: Option<String>,
    /// Delete the whole file after any line ops.
    #[serde(default)]
    delete: bool,
}

/// The file-level effect of one call, applied after its line ops.
#[derive(Debug, Clone, PartialEq, Eq)]
enum FileLevelOp {
    None,
    Move(String),
    Delete,
}

impl HashlineEditInput {
    /// The file-level effect, or the reason the call names an impossible pair.
    fn file_level_op(&self) -> Result<FileLevelOp> {
        match (&self.move_to, self.delete) {
            (Some(_), true) => anyhow::bail!(
                "`move_to` and `delete` cannot be combined: a file is either moved to a new path or removed."
            ),
            (Some(destination), false) => Ok(FileLevelOp::Move(destination.clone())),
            (None, true) => Ok(FileLevelOp::Delete),
            (None, false) => Ok(FileLevelOp::None),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HashlineOp {
    start_anchor: String,
    /// `""` is read as omitted, so the op covers its start line alone.
    #[serde(default, deserialize_with = "super::serde_coerce::opt_string_empty_as_none")]
    end_anchor: Option<String>,
    #[serde(default)]
    new_text: Option<String>,
    #[serde(default)]
    kind: HashlineOpKind,
    #[serde(default)]
    block: bool,
}

/// What an anchored op does to its span.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum HashlineOpKind {
    /// Replace the span with `new_text`; an empty string deletes it.
    #[default]
    Replace,
    /// Insert `new_text` before the line named by `start_anchor`.
    InsertBefore,
    /// Insert `new_text` after the line named by `start_anchor`.
    InsertAfter,
    /// Delete the span and ignore `new_text`.
    Delete,
}

struct Anchor {
    raw: String,
    line: usize,
    tag: Tag,
}

struct ResolvedOp<'a> {
    start: usize,
    end: usize,
    start_anchor: String,
    end_anchor: String,
    parts: Vec<&'a str>,
    kind: HashlineOpKind,
    /// Anchor rebases and other notices for this op, in the order they happened.
    notes: Vec<String>,
}

impl ResolvedOp<'_> {
    fn describe(&self) -> String {
        if self.start == self.end {
            format!("line {}", self.start)
        } else {
            format!("lines {}-{}", self.start, self.end)
        }
    }
}

fn parse_anchor(raw: &str) -> Result<Anchor> {
    let text = raw.trim();
    let Some((line_text, rest)) = text.split_once('#') else {
        anyhow::bail!("anchor `{raw}` is not `{{line}}#{{tag}}` (for example `12#a1b2`)");
    };
    if line_text.is_empty() || !line_text.chars().all(|c| c.is_ascii_digit()) {
        anyhow::bail!("anchor `{raw}` has no 1-based line number before `#`");
    }
    let line: usize = line_text
        .parse()
        .map_err(|_| anyhow::anyhow!("anchor `{raw}` has an unreadable line number"))?;
    if line == 0 {
        anyhow::bail!("anchor `{raw}` names line 0; line numbers start at 1");
    }
    if rest.starts_with(TRUNCATED_TAG) {
        anyhow::bail!(
            "anchor `{raw}` carries `{TRUNCATED_TAG}`, which marks a line cut by the read length limit and names no content. \
             Re-read the file without the anchor or edit that line another way."
        );
    }
    if rest.len() < TAG_LEN || !rest.is_char_boundary(TAG_LEN) {
        anyhow::bail!("anchor `{raw}` has no four-character tag after `#`");
    }
    let tag_text = &rest[..TAG_LEN];
    let Some(tag) = Tag::parse_hex(tag_text) else {
        anyhow::bail!("anchor `{raw}` has a non-hex tag `{tag_text}`; a tag is four hexadecimal characters");
    };
    let tail = &rest[TAG_LEN..];
    if !tail.is_empty() && !tail.starts_with(':') {
        anyhow::bail!("anchor `{raw}` has more than four characters after `#`; expected a four-character tag");
    }
    Ok(Anchor {
        raw: text.to_string(),
        line,
        tag,
    })
}

/// One trailing line ending separates lines; it is not content. Carriage
/// returns from CRLF input are stripped because [`render`] writes the target
/// file's own line endings.
fn new_text_parts(new_text: &str) -> Vec<&str> {
    if new_text.is_empty() {
        return Vec::new();
    }
    let text = new_text.strip_suffix('\n').unwrap_or(new_text);
    let text = text.strip_suffix('\r').unwrap_or(text);
    text.split('\n')
        .map(|part| part.strip_suffix('\r').unwrap_or(part))
        .collect()
}

/// Re-anchors a stale anchor by searching within ±20 lines for its tag.
///
/// A stale anchor is usually a line-number drift from an edit made since the
/// read. Exactly one matching tag in the neighbourhood is decisive; zero or
/// several keep the original refusal, because guessing would edit the wrong
/// line.
fn relocate(anchor: &Anchor, lines: &[&str]) -> Option<usize> {
    let line = anchor.line;
    let low = line.saturating_sub(20).max(1);
    let high = line.saturating_add(20).min(lines.len());
    let mut hit = None;
    for candidate in low..=high {
        if candidate == line {
            continue;
        }
        if let Some(text) = lines.get(candidate - 1)
            && tag_for(text.as_bytes()) == anchor.tag
        {
            if hit.is_some() {
                return None;
            }
            hit = Some(candidate);
        }
    }
    hit
}

fn resolve_one_anchor(
    anchor: &mut Anchor,
    lines: &[&str],
    file_path: &str,
    notes: &mut Vec<String>,
) -> std::result::Result<(), String> {
    match lines.get(anchor.line - 1) {
        Some(text) if tag_for(text.as_bytes()) == anchor.tag => Ok(()),
        in_range => {
            let Some(replacement) = relocate(anchor, lines) else {
                return Err(match in_range {
                    Some(text) => format!(
                        "anchor `{}` is stale: expected tag {}, actual tag {} at line {} (`{}`)",
                        anchor.raw,
                        anchor.tag,
                        tag_for(text.as_bytes()),
                        anchor.line,
                        text
                    ),
                    None => format!(
                        "anchor `{}` names line {} but {file_path} has {} line(s)",
                        anchor.raw,
                        anchor.line,
                        lines.len()
                    ),
                });
            };
            notes.push(format!("  ↻ anchor {} rebased to line {}", anchor.raw, replacement));
            anchor.line = replacement;
            Ok(())
        }
    }
}

fn resolve_ops<'a>(
    ops: &'a [HashlineOp],
    content: &str,
    lines: &[&str],
    file_path: &str,
) -> Result<Vec<ResolvedOp<'a>>> {
    let mut resolved = Vec::with_capacity(ops.len());
    let mut failures = Vec::new();
    let label = |index: usize| {
        if ops.len() == 1 {
            String::new()
        } else {
            format!("op {}: ", index + 1)
        }
    };

    for (index, op) in ops.iter().enumerate() {
        let mut start = match parse_anchor(&op.start_anchor) {
            Ok(anchor) => anchor,
            Err(error) => {
                failures.push(format!("{}{error}", label(index)));
                continue;
            }
        };
        let single_line = matches!(op.kind, HashlineOpKind::InsertBefore | HashlineOpKind::InsertAfter);
        let explicit_end = if single_line {
            None
        } else {
            match op.end_anchor.as_deref() {
                Some(raw) => match parse_anchor(raw) {
                    Ok(anchor) => Some(anchor),
                    Err(error) => {
                        failures.push(format!("{}{error}", label(index)));
                        continue;
                    }
                },
                None => None,
            }
        };

        let mut notes = Vec::new();
        if let Err(error) = resolve_one_anchor(&mut start, lines, file_path, &mut notes) {
            failures.push(format!("{}{error}", label(index)));
            continue;
        }
        let mut end = match explicit_end {
            Some(mut end) if end.raw != start.raw => {
                if let Err(error) = resolve_one_anchor(&mut end, lines, file_path, &mut notes) {
                    failures.push(format!("{}{error}", label(index)));
                    continue;
                }
                end
            }
            Some(mut end) => {
                end.line = start.line;
                end
            }
            None => Anchor {
                raw: start.raw.clone(),
                line: start.line,
                tag: start.tag,
            },
        };

        if start.line > end.line {
            failures.push(format!(
                "{}start_anchor `{}` names line {} but end_anchor `{}` names line {}; the span must run downward",
                label(index),
                start.raw,
                start.line,
                end.raw,
                end.line
            ));
            continue;
        }

        if op.block {
            let expanded = horon_agent_ast::Lang::from_path(Path::new(file_path))
                .and_then(|lang| horon_agent_ast::enclosing_block(content, lang, start.line));
            match expanded {
                Some((block_start, block_end)) => {
                    start.line = block_start;
                    end.line = block_end;
                }
                None => {
                    failures.push(format!(
                        "{}block=true needs a supported language and a block at line {}",
                        label(index),
                        start.line
                    ));
                    continue;
                }
            }
        }

        let parts = match op.kind {
            HashlineOpKind::Delete => Vec::new(),
            kind => match op.new_text.as_deref() {
                Some(new_text) => new_text_parts(new_text),
                None => {
                    let kind_label = match kind {
                        HashlineOpKind::Replace => "replace",
                        HashlineOpKind::InsertBefore => "insert_before",
                        HashlineOpKind::InsertAfter => "insert_after",
                        HashlineOpKind::Delete => unreachable!(),
                    };
                    failures.push(format!(
                        "{}`new_text` is required for `{kind_label}` (pass `new_text: \"\"` or `kind: \"delete\"` to delete a span)",
                        label(index)
                    ));
                    continue;
                }
            },
        };
        resolved.push(ResolvedOp {
            start: start.line,
            end: end.line,
            start_anchor: start.raw,
            end_anchor: end.raw,
            parts,
            kind: op.kind,
            notes,
        });
    }

    if failures.is_empty() {
        let mut ordered: Vec<&ResolvedOp<'_>> = resolved.iter().collect();
        ordered.sort_by_key(|op| op.start);
        for pair in ordered.windows(2) {
            if pair[0].end >= pair[1].start {
                failures.push(format!(
                    "spans overlap: {} (from `{}`) and {} (from `{}`)",
                    pair[0].describe(),
                    pair[0].start_anchor,
                    pair[1].describe(),
                    pair[1].start_anchor
                ));
            }
        }
    }

    if failures.is_empty() {
        return Ok(resolved);
    }

    if ops.len() == 1 {
        return Err(anyhow::anyhow!(
            "No changes written to {file_path}. {}",
            failures.remove(0)
        ));
    }
    Err(anyhow::anyhow!(
        "No changes written to {file_path}. {} of {} anchored edits failed:\n{}\n\
         Every anchor is checked against the file as it is on disk before anything is written.",
        failures.len(),
        ops.len(),
        failures
            .iter()
            .map(|failure| format!("  ✗ {failure}"))
            .collect::<Vec<_>>()
            .join("\n")
    ))
}

fn render(raw_parts: &[&str], ops: &[ResolvedOp<'_>], base_len: usize) -> String {
    let added_bytes: usize = ops
        .iter()
        .map(|op| op.parts.iter().map(|part| part.len() + 2).sum::<usize>())
        .sum();
    let mut out = String::with_capacity(base_len + added_bytes);
    let mut first = true;
    let mut push_part = |part: &str, add_cr: bool| {
        if !first {
            out.push('\n');
        }
        first = false;
        out.push_str(part);
        if add_cr && !part.ends_with('\r') {
            out.push('\r');
        }
    };

    // Split at `\n`, a line of a CRLF file keeps its `\r`; only what follows the
    // last line end has none. New text takes the ending of the line it is put at.
    let crlf_file =
        matches!(raw_parts, [lines @ .., _] if !lines.is_empty() && lines.iter().all(|line| line.ends_with('\r')));

    let mut ordered: Vec<&ResolvedOp<'_>> = ops.iter().collect();
    ordered.sort_by_key(|op| op.start);
    let mut cursor = 0usize;
    for op in ordered {
        let start = op.start - 1;
        let end = op.end - 1;
        for &part in &raw_parts[cursor..start] {
            push_part(part, false);
        }
        let anchor_cr = raw_parts.get(end).is_some_and(|line| line.ends_with('\r'));
        match op.kind {
            HashlineOpKind::Replace | HashlineOpKind::Delete => {
                for (index, &part) in op.parts.iter().enumerate() {
                    push_part(part, anchor_cr || (crlf_file && index + 1 < op.parts.len()));
                }
            }
            HashlineOpKind::InsertBefore => {
                for &part in &op.parts {
                    push_part(part, anchor_cr || crlf_file);
                }
                for &part in &raw_parts[start..=end] {
                    push_part(part, false);
                }
            }
            HashlineOpKind::InsertAfter => {
                for (index, &part) in raw_parts[start..=end].iter().enumerate() {
                    push_part(part, crlf_file && start + index == end && !op.parts.is_empty());
                }
                for (index, &part) in op.parts.iter().enumerate() {
                    push_part(part, anchor_cr || (crlf_file && index + 1 < op.parts.len()));
                }
            }
        }
        cursor = end + 1;
    }
    for &part in &raw_parts[cursor..] {
        push_part(part, false);
    }
    // When a file has no trailing newline (`raw_parts` does not end with `""`),
    // deleting its last line(s) can leave the preceding line's `\r` at EOF
    // with no `\n` after it. Strip that orphaned carriage return.
    let had_trailing_newline = raw_parts.last() == Some(&"");
    let had_trailing_cr = raw_parts.last().is_some_and(|last| last.ends_with('\r'));
    if !had_trailing_newline && !had_trailing_cr && out.ends_with('\r') {
        out.pop();
    }
    out
}

type NoopKey = (String, String);
type NoopEntry = (u64, u32);

/// `(session, path)` -> `(content hash, consecutive identical no-ops)`.
static NOOP_TRACKER: LazyLock<Mutex<HashMap<NoopKey, NoopEntry>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn content_hash(text: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// Counts an op set that leaves the file byte-identical, keyed by the current
/// content so a real change in between restarts the streak.
fn record_noop(session_id: &str, path: &Path, content: &str) -> u32 {
    let key = (session_id.to_string(), path.to_string_lossy().to_string());
    let hash = content_hash(content);
    let mut tracker = NOOP_TRACKER.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let entry = tracker.entry(key).or_insert((hash, 0));
    if entry.0 == hash {
        entry.1 += 1;
    } else {
        *entry = (hash, 1);
    }
    entry.1
}

fn clear_noop(session_id: &str, path: &Path) {
    let key = (session_id.to_string(), path.to_string_lossy().to_string());
    NOOP_TRACKER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&key);
}

pub(crate) fn forget_session(session_id: &str) {
    NOOP_TRACKER
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .retain(|(recorded_session, _), _| recorded_session != session_id);
}

/// `edit`'s parameters in hashline mode.
pub(super) fn parameters_schema() -> Value {
    json!({
        "type": "object",
        "required": ["file_path"],
        "properties": {
            "intent": super::intent_schema_property(),
            "file_path": {
                "type": "string",
                "description": "File path."
            },
            "move_to": {
                "type": "string",
                "description": "New path; must not exist."
            },
            "delete": {"type": "boolean"},
            "ops": {
                "type": "array",
                "description": "Applied all or none; spans may not overlap.",
                "minItems": 1,
                "items": {
                    "type": "object",
                    "required": ["start_anchor"],
                    "properties": {
                        "start_anchor": {
                            "type": "string",
                            "description": "`line#tag` from `read`."
                        },
                        "end_anchor": {
                            "type": "string",
                            "description": "Last line, inclusive; omit for one line."
                        },
                        "new_text": {
                            "type": "string",
                            "description": "New text; empty deletes the span."
                        },
                        "kind": {
                            "type": "string",
                            "enum": ["replace", "insert_before", "insert_after", "delete"],
                            "description": "Default replace."
                        },
                        "block": {
                            "type": "boolean",
                            "description": "Widen to the enclosing block."
                        }
                    }
                }
            }
        }
    })
}

/// Apply one hashline-grammar `edit` call. The caller has already run the path
/// policy over `file_path` and `move_to`.
pub(super) async fn execute(input: Value, ctx: ToolContext) -> Result<ToolOutput> {
    let mut params: HashlineEditInput = serde_json::from_value(input)?;
    let file_op = params.file_level_op()?;
    if params.ops.is_empty() && file_op == FileLevelOp::None {
        anyhow::bail!("`ops` must contain at least one anchored edit, or name `move_to` or `delete`.");
    }
    let path = ctx.resolve_path(Path::new(&params.file_path));
    if path.symlink_metadata().is_ok_and(|meta| meta.file_type().is_symlink()) && !path.exists() {
        anyhow::bail!("{} is a dangling symbolic link", params.file_path);
    }
    if !path.exists() {
        return Err(super::read::file_not_found(&params.file_path, &path, Vec::new(), &ctx));
    }
    if let Some(refusal) = super::generated_guard::refusal(&path, &params.file_path) {
        anyhow::bail!(refusal);
    }
    if params.delete
        && let Some(refusal) = super::path_policy::catastrophic_delete_refusal(&path, &params.file_path, &ctx)
    {
        anyhow::bail!(refusal);
    }
    // A move is decided before any write: an existing destination is
    // refused rather than overwritten, because moving onto a file the model
    // has not read would lose it, and `apply_patch` remains the way to
    // replace a destination's contents deliberately.
    let move_destination = match &file_op {
        FileLevelOp::Move(destination) => {
            let resolved = ctx.resolve_path(Path::new(destination));
            if resolved == path {
                anyhow::bail!("`move_to` names the file itself: {destination}");
            }
            if let Some(refusal) = super::generated_guard::refusal(&resolved, destination) {
                anyhow::bail!(refusal);
            }
            if resolved.symlink_metadata().is_ok() {
                anyhow::bail!(
                    "`move_to` destination already exists: {destination}. Choose a new path; `hashline_edit` never overwrites a destination."
                );
            }
            Some(resolved)
        }
        FileLevelOp::Delete | FileLevelOp::None => None,
    };

    let mut stripped_prefix_lines = 0usize;
    for op in &mut params.ops {
        if let Some(new_text) = &mut op.new_text {
            let (stripped, count) = super::write::strip_hashline_prefixes(new_text);
            if count > 0 {
                *new_text = stripped.into_owned();
                stripped_prefix_lines += count;
            }
        }
    }

    let _locks =
        super::file_lock::lock_all(std::iter::once(path.clone()).chain(move_destination.iter().cloned())).await;
    if let (FileLevelOp::Move(destination), Some(dest)) = (&file_op, &move_destination)
        && dest.symlink_metadata().is_ok()
    {
        anyhow::bail!(
            "`move_to` destination already exists: {destination}. Choose a new path; `hashline_edit` never overwrites a destination."
        );
    }
    let content = super::file_write::read_regular_text(&path)
        .await
        .map_err(|error| super::file_write::unreadable_text(&params.file_path, &error))?;
    let (content, notebook) = super::notebook::open(&path, content);

    let (ops, new_content): (Vec<ResolvedOp<'_>>, Cow<'_, str>) = if params.ops.is_empty() {
        (Vec::new(), Cow::Borrowed(content.as_str()))
    } else {
        // The anchors name the text `read` printed, which has no byte order mark.
        let (mark, text) = super::file_write::split_byte_order_mark(&content);
        let lines: Vec<&str> = text.lines().collect();
        let resolved = resolve_ops(&params.ops, text, &lines, &params.file_path)?;
        let raw_parts: Vec<&str> = text.split('\n').collect();
        let mut rendered = render(&raw_parts, &resolved, content.len());
        rendered.insert_str(0, mark);
        (resolved, Cow::Owned(rendered))
    };
    let new_text = new_content.as_ref();
    let content_changed = new_text != content;

    if !content_changed && file_op == FileLevelOp::None {
        let streak = record_noop(&ctx.session_id, &path, &content);
        if streak >= 3 {
            return Ok(ToolOutput::new(format!(
                "STOP. Edits to {} have been a byte-identical no-op 3 times in a row. Re-read the file and change your approach.",
                params.file_path
            )));
        }
        return Ok(ToolOutput::new(format!(
            "No changes: the edits reproduce the current content of {}.",
            params.file_path
        )));
    }
    clear_noop(&ctx.session_id, &path);

    let before = super::undo::bytes(super::notebook::original(notebook.as_ref(), &content).as_bytes());
    let file_content = super::notebook::file_content(notebook.as_ref(), new_text)?;
    let mut pending: Vec<super::undo::PendingFile> = Vec::new();
    match &file_op {
        FileLevelOp::None => {
            pending.push(super::file_write::replace(&path, file_content.as_bytes(), Some(before)).await?);
        }
        FileLevelOp::Delete => {
            tokio::fs::remove_file(&path)
                .await
                .map_err(|error| anyhow::anyhow!("cannot delete {}: {error}", params.file_path))?;
            pending.push(super::undo::PendingFile {
                path: path.clone(),
                before,
                after: super::undo::ABSENT,
            });
        }
        FileLevelOp::Move(destination) => {
            let Some(dest) = &move_destination else {
                anyhow::bail!("`move_to` is missing its destination path.");
            };
            let moved = super::file_write::replace(dest, file_content.as_bytes(), None).await?;
            if let Err(error) = tokio::fs::remove_file(&path).await {
                // Leave one file, not two: drop the copy we just wrote.
                if let Err(rollback) = tokio::fs::remove_file(dest).await {
                    crate::logging::warn(&format!(
                        "hashline_edit: cannot roll back {} after a failed move: {rollback}",
                        dest.display()
                    ));
                }
                anyhow::bail!(
                    "cannot remove {} after writing {destination}: {error}",
                    params.file_path
                );
            }
            pending.push(moved);
            pending.push(super::undo::PendingFile {
                path: path.clone(),
                before,
                after: super::undo::ABSENT,
            });
        }
    }
    // One mutation unit for the whole call, so `undo` reverses the edits and
    // the file-level effect together.
    super::undo::record(&ctx, pending);

    let intent = params.intent.clone().filter(|value| !value.trim().is_empty());
    let (diff, stats) = match &file_op {
        FileLevelOp::None => {
            super::file_diff::unified_with_stats(&params.file_path, &params.file_path, &content, new_text)
        }
        FileLevelOp::Delete => super::file_diff::unified_with_stats(&params.file_path, "/dev/null", &content, ""),
        FileLevelOp::Move(destination) => {
            super::file_diff::unified_with_stats(&params.file_path, destination, &content, new_text)
        }
    };
    super::edit_stats::record_counts(&ctx, stats).await;
    let summary = match &file_op {
        FileLevelOp::None => format!(
            "applied {} anchored edit{} ({})",
            ops.len(),
            if ops.len() == 1 { "" } else { "s" },
            ops.iter().map(ResolvedOp::describe).collect::<Vec<_>>().join(", ")
        ),
        FileLevelOp::Delete => "deleted the file".to_string(),
        FileLevelOp::Move(destination) => format!("moved the file to {destination}"),
    };
    super::edit_diagnostics::publish(FileTouch {
        session_id: ctx.session_id.clone(),
        path: path.to_path_buf(),
        op: FileOp::Edit,
        intent,
        summary: Some(summary),
        detail: touch_preview(&diff),
    });
    if let FileLevelOp::Move(destination) = &file_op {
        super::edit_diagnostics::publish(FileTouch {
            session_id: ctx.session_id.clone(),
            path: move_destination
                .clone()
                .unwrap_or_else(|| Path::new(destination).to_path_buf()),
            op: FileOp::Write,
            intent: None,
            summary: Some(format!("moved here from {}", params.file_path)),
            detail: None,
        });
    }

    let mut body = match &file_op {
        FileLevelOp::None => format!(
            "Edited {}: applied {} anchored edit{}\n",
            params.file_path,
            ops.len(),
            if ops.len() == 1 { "" } else { "s" }
        ),
        FileLevelOp::Delete => format!("Deleted {}.\n", params.file_path),
        FileLevelOp::Move(destination) => format!("Moved {} to {destination}.\n", params.file_path),
    };
    for op in &ops {
        let from = if op.start_anchor == op.end_anchor {
            format!("`{}`", op.start_anchor)
        } else {
            format!("`{}`..`{}`", op.start_anchor, op.end_anchor)
        };
        match op.kind {
            HashlineOpKind::InsertBefore => body.push_str(&format!(
                "  ✓ inserted {} line{} before line {}\n",
                op.parts.len(),
                if op.parts.len() == 1 { "" } else { "s" },
                op.start
            )),
            HashlineOpKind::InsertAfter => body.push_str(&format!(
                "  ✓ inserted {} line{} after line {}\n",
                op.parts.len(),
                if op.parts.len() == 1 { "" } else { "s" },
                op.end
            )),
            HashlineOpKind::Delete => body.push_str(&format!("  ✓ deleted {}\n", op.describe())),
            HashlineOpKind::Replace => body.push_str(&format!(
                "  ✓ {} -> {} replacement line{}\n",
                op.describe(),
                op.parts.len(),
                if op.parts.len() == 1 { "" } else { "s" }
            )),
        }
        body.push_str(&format!("    anchors {from}\n"));
        for note in &op.notes {
            body.push_str(note);
            body.push('\n');
        }
    }
    if !ops.is_empty() && file_op == FileLevelOp::Delete {
        body.push_str("  (the file is gone, so these line edits were not kept)\n");
    }
    if !diff.trim().is_empty() && diff.trim_start().starts_with("---") {
        body.push_str("\nDiff:\n");
        body.push_str(diff.trim_end());
    }
    if stripped_prefix_lines > 0 {
        body.push_str(&format!(
            "\n(Stripped read-output line prefixes from {stripped_prefix_lines} lines before writing.)"
        ));
    }
    if file_op == FileLevelOp::None {
        super::config_edit_notice::append_config_edit_notice(&mut body, &path, &content, new_text);
        if let Some(extra) = super::nested_agents::inject_rules_for_path(&path, &ctx) {
            body.push_str(&extra);
        }
    }

    let file_change = match &file_op {
        FileLevelOp::None => super::file_diff::FileChange {
            path: path.clone(),
            old_path: None,
            old_text: Some(content.clone()),
            new_text: new_text.to_string(),
            deleted: false,
            created: false,
        },
        FileLevelOp::Delete => super::file_diff::FileChange {
            path: path.clone(),
            old_path: None,
            old_text: Some(content.clone()),
            new_text: String::new(),
            deleted: true,
            created: false,
        },
        FileLevelOp::Move(_) => super::file_diff::FileChange {
            path: move_destination.clone().unwrap_or_else(|| path.clone()),
            old_path: Some(path.clone()),
            old_text: Some(content.clone()),
            new_text: new_text.to_string(),
            deleted: false,
            created: false,
        },
    };
    Ok(super::file_diff::attach_file_changes(
        super::file_diff::attach(ToolOutput::new(body).with_title(params.file_path.clone()), diff),
        vec![file_change],
    ))
}

#[cfg(test)]
#[path = "hashline_edit_tests.rs"]
mod hashline_edit_tests;
