//! Virtual URI dispatch (`agent://`, `artifact://`, `rule://`, `skill://`,
//! `horon://`, `history://`, `memory://`) and scheme classification for `read`.

use super::{ReadInput, ReadRangeStyle, normalize_read_range, page_text, read_horon, read_memory_url, read_skill};
use crate::tool::read_selector::{Selector, render_range, render_with_selector, split_uri_and_selector};
use crate::tool::{ToolContext, ToolOutput};
use anyhow::Result;

#[path = "read_rule.rs"]
mod read_rule;

/// Dispatch virtual URI schemes before resolving `params.file_path` as a local
/// filesystem path.
pub(super) async fn try_read_virtual_url(params: &ReadInput, ctx: &ToolContext) -> Option<Result<ToolOutput>> {
    if crate::agent_result_cache::is_agent_url(&params.file_path) {
        return Some(read_agent_url(params, ctx));
    }
    if starts_with_ignore_ascii_case(&params.file_path, "artifact://") {
        return Some(read_artifact_url(params, ctx).await);
    }
    if starts_with_ignore_ascii_case(&params.file_path, read_rule::SCHEME) {
        return Some(read_rule::read_rule_url(params, ctx));
    }
    if starts_with_ignore_ascii_case(&params.file_path, read_skill::SCHEME) {
        return Some(read_skill::read_skill_url(params, ctx).await);
    }
    if starts_with_ignore_ascii_case(&params.file_path, crate::tool::horon_agent_docs::SCHEME) {
        return Some(read_horon::read_horon_url(params));
    }
    if is_history_url(&params.file_path) {
        return Some(read_history_url(params, ctx));
    }
    if read_memory_url::is_memory_url(&params.file_path) {
        return Some(read_memory_url::read_memory_url(params, ctx));
    }
    None
}

/// A path that leaves the filesystem: an `agent://` reference or any URL scheme.
///
/// `artifact://`, `history://`, `horon://`, `memory://`, `rule://` and `skill://` name local
/// data, so they are not network effects even though they look like URLs.
pub(super) fn is_remote_path(path: &str) -> bool {
    if starts_with_ignore_ascii_case(path, "artifact://")
        || starts_with_ignore_ascii_case(path, "history://")
        || starts_with_ignore_ascii_case(path, read_rule::SCHEME)
        || starts_with_ignore_ascii_case(path, read_skill::SCHEME)
        || starts_with_ignore_ascii_case(path, crate::tool::horon_agent_docs::SCHEME)
        || read_memory_url::is_memory_url(path)
    {
        return false;
    }
    crate::agent_result_cache::is_agent_url(path) || path.contains("://")
}

pub(super) fn starts_with_ignore_ascii_case(value: &str, prefix: &str) -> bool {
    value
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// Read a session artifact through the same selector grammar as a file read.
async fn read_artifact_url(params: &ReadInput, ctx: &ToolContext) -> Result<ToolOutput> {
    let (uri, selector) = split_uri_and_selector(&params.file_path)?;
    let rest = uri.find("://").map(|index| &uri[index + 3..]).unwrap_or("").trim();
    if rest.is_empty() || !rest.chars().all(|ch| ch.is_ascii_digit()) {
        return Err(anyhow::anyhow!("artifact:// ID must be numeric, got: {rest}"));
    }
    let id: u64 = rest
        .parse()
        .map_err(|_| anyhow::anyhow!("artifact:// ID must be numeric, got: {rest}"))?;
    let path = crate::artifacts::path(&ctx.session_id, id)?;
    let content = tokio::fs::read_to_string(&path).await?;
    let output = page_text(params, &selector, &content)?;
    Ok(ToolOutput::new(output).with_title(params.file_path.clone()))
}

/// Whether a path names the stored-transcript reader (`history://...`).
fn is_history_url(path: &str) -> bool {
    path.get(.."history://".len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("history://"))
}

/// Renders this session's stored transcript, then pages it like a file.
///
/// The transcript is the durable history, not the provider-bound view: a
/// compacted-away message is still here. Selectors and offset/limit apply to
/// the rendered text exactly as they do to a file read, so `history://current:1-5`
/// is a bounded peek rather than a whole-transcript dump.
///
/// `history://<session-id>` reads a session in this session's spawn tree: the
/// same boundary a consult fork uses, so a coordinator can re-read a child's
/// transcript after it finished without being able to browse anyone else's.
fn read_history_url(params: &ReadInput, ctx: &ToolContext) -> Result<ToolOutput> {
    if !crate::config::config().tools.context_notes {
        return Err(anyhow::anyhow!(
            "history:// is available when [tools] context_notes is on."
        ));
    }
    let (target, selector) = split_uri_and_selector(&params.file_path)?;
    // The scheme is matched case-insensitively, exactly as the dispatch that
    // routed here did.
    let scheme = "history://";
    let requested = target
        .get(..scheme.len())
        .filter(|prefix| prefix.eq_ignore_ascii_case(scheme))
        // A byte slice of a longer string can split a character, and a URL
        // that does can only be malformed anyway.
        .and_then(|_| target.get(scheme.len()..))
        .ok_or_else(|| {
            anyhow::anyhow!("Only history://current and history://<session-id> are supported, got: {target}")
        })?;
    let session_id = if requested.eq_ignore_ascii_case("current") {
        ctx.session_id.clone()
    } else {
        requested.to_string()
    };

    let explicit_range =
        params.start_line.is_some() || params.end_line.is_some() || params.offset.is_some() || params.limit.is_some();
    if !matches!(selector, Selector::None) && explicit_range {
        return Err(anyhow::anyhow!(
            "Use either a path selector (path:N-M) or start_line/end_line/offset/limit, not both."
        ));
    }

    let unavailable = || anyhow::anyhow!("No stored history for this session yet.");
    let session = crate::session::Session::load(&session_id).map_err(|_| unavailable())?;
    // One rule decides who may read another session's records: the same spawn
    // tree boundary a consult fork uses, applied here to stored transcripts.
    if session_id != ctx.session_id {
        crate::session_scope::ensure_visible(&ctx.session_id, &session)?;
    }
    let stored = session.history_messages().map_err(|_| unavailable())?;
    if stored.is_empty() {
        return Err(unavailable());
    }

    let text = render_stored_history(&stored);
    let (mut output, more, last_line) = if matches!(selector, Selector::None) {
        let range = normalize_read_range(params)?;
        let rendered = render_range(&text, range.offset, range.limit, false);
        let more = rendered.more.then(|| {
            let hint = match range.style {
                ReadRangeStyle::OffsetLimit => format!("offset={}", rendered.last_line),
                ReadRangeStyle::StartEnd => format!("start_line={}", rendered.last_line + 1),
            };
            format!(
                "\n... {} more lines (use {} to continue)\n",
                rendered.total_lines - rendered.last_line,
                hint
            )
        });
        (rendered.body, more, rendered.last_line)
    } else {
        let rendered = render_with_selector(&text, &selector, false)?;
        let more = rendered.more.then(|| {
            format!(
                "\n\n[{} more lines in file. Use :{} to continue]",
                rendered.total_lines - rendered.last_line,
                rendered.last_line + 1
            )
        });
        (rendered.body, more, rendered.last_line)
    };
    if let Some(more) = more {
        output.push_str(&more);
    }
    if output.is_empty() {
        output.push_str(&format!("(no messages at or after line {last_line})"));
    }

    Ok(ToolOutput::new(output).with_title(if session_id == ctx.session_id {
        "history://current".to_string()
    } else {
        format!("history://{session_id}")
    }))
}

/// Plain-text rendering of the stored transcript.
///
/// Each message becomes `## {role} #{index}`, its text blocks verbatim, tool
/// calls as `→ {name} {compact json input}`, and tool results as
/// `← {first 2000 chars}`. Reasoning and provider-native blocks are dropped:
/// they are not something a model can act on when re-reading its own history.
fn render_stored_history(messages: &[crate::session::StoredMessage]) -> String {
    let mut out = String::new();
    for (index, message) in messages.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let role = match message.role {
            crate::message::Role::User => "user",
            crate::message::Role::Assistant => "assistant",
        };
        out.push_str(&format!("## {role} #{}\n", index + 1));
        for block in &message.content {
            match block {
                crate::message::ContentBlock::Text { text, .. } => {
                    out.push_str(text);
                    out.push('\n');
                }
                crate::message::ContentBlock::ToolUse { name, input, .. } => match serde_json::to_string(input) {
                    Ok(serialized) => out.push_str(&format!("→ {name} {serialized}\n")),
                    Err(_) => out.push_str(&format!("→ {name} \n")),
                },
                crate::message::ContentBlock::ToolResult { content, .. } => {
                    let preview: String = content.chars().take(2000).collect();
                    out.push_str(&format!("← {preview}\n"));
                }
                _ => {}
            }
        }
    }
    out
}

fn read_agent_url(params: &ReadInput, ctx: &ToolContext) -> Result<ToolOutput> {
    if params.offset.is_some()
        || params.start_line.is_some()
        || params.end_line.is_some()
        || params.limit.is_some()
        || params.hashline == Some(true)
    {
        return Err(crate::agent_result_cache::AgentUrlError::RangeNotApplicable.into());
    }
    let rest = crate::agent_result_cache::strip_scheme(&params.file_path)
        .ok_or_else(|| anyhow::anyhow!("not an agent:// path: {}", params.file_path))?;
    let text = crate::agent_result_cache::read(rest, &ctx.session_id)?;
    Ok(ToolOutput::new(text).with_title(params.file_path.clone()))
}
