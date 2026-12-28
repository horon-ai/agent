//! Wire-only pruning of tool results that no longer earn their tokens.
//!
//! The plan is computed from the transcript and applied only to the provider
//! request copy: stored history always keeps the original tool output, so a
//! resumed session or a rewind can still read what was elided. Nothing here
//! mutates a message; callers rewrite their own copy using [`PRUNED_SUPERSEDED_TEXT`]
//! and [`PRUNED_USELESS_TEXT`].

use crate::message_token_count;
use horon_agent_message_types::{ContentBlock, Message, Role};
use horon_agent_time::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Why a tool result is replaced on the provider request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PruneKind {
    /// A later read of the same file made this one redundant.
    Superseded,
    /// The result told the agent nothing (no output, empty grep).
    Useless,
}

/// Replacement text for [`PruneKind::Superseded`] results.
pub const PRUNED_SUPERSEDED_TEXT: &str = "[Superseded by a newer read of this file]";
/// Replacement text for [`PruneKind::Useless`] results.
pub const PRUNED_USELESS_TEXT: &str = "[Uneventful result elided]";

/// Tokens allowed after a prune candidate before the prompt cache is assumed
/// to have been rewritten anyway.
pub const CACHE_GUARD_TOKENS: usize = 8_000;
/// Age at which the newest message makes the prompt cache cold regardless of
/// how many tokens follow a candidate.
pub const CACHE_GUARD_AGE_SECS: i64 = 30 * 60;
/// How many newer messages a useless result must have before it is pruned.
pub const USELESS_MIN_NEWER_MESSAGES: usize = 6;

/// Mirrors the bash tool's empty-success text
/// (`crates/app-core/src/tool/bash.rs`), which compaction-core cannot import.
const NO_OUTPUT_RESULT: &str = "Command completed successfully (no output)";

/// Shape of the `read` call that produced a result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ReadForm {
    /// Whole file, no paging.
    Whole,
    /// Any line selector or start/end/offset/limit paging.
    Ranged,
    /// `:raw` output: no line numbers, no line-length cut.
    Raw,
}

/// Identity of a read within the transcript: the same file read the same way.
type ReadKey<'a> = (&'a str, ReadForm);

/// A non-error `read` result and what it covers.
#[derive(Debug)]
struct ReadObservation<'a> {
    index: usize,
    tool_use_id: &'a str,
    key: ReadKey<'a>,
    complete: bool,
}

/// Newly prunable tool-use ids, in transcript order.
///
/// `already` is the persisted ledger: an id in it is never planned again (the
/// caller still applies the ledger when rewriting, so this only reports new
/// work). Results are only returned for messages old enough that rewriting
/// their text does not throw away the prompt cache for the newest turn.
pub fn plan_prunes(
    messages: &[Message],
    already: &BTreeMap<String, PruneKind>,
    now: Timestamp,
) -> Vec<(String, PruneKind)> {
    if messages.is_empty() {
        return Vec::new();
    }

    let uses = tool_uses(messages);
    let reads = read_observations(messages, &uses);
    let mut reads_by_id: HashMap<&str, usize> = HashMap::with_capacity(reads.len());
    let mut newest_by_key: HashMap<ReadKey<'_>, usize> = HashMap::new();
    let mut newest_complete_by_path: HashMap<&str, usize> = HashMap::new();
    for (obs_idx, observation) in reads.iter().enumerate() {
        reads_by_id.entry(observation.tool_use_id).or_insert(obs_idx);
        let slot = newest_by_key.entry(observation.key).or_insert(observation.index);
        *slot = (*slot).max(observation.index);
        if observation.complete {
            let slot = newest_complete_by_path
                .entry(observation.key.0)
                .or_insert(observation.index);
            *slot = (*slot).max(observation.index);
        }
    }

    let aged = messages
        .iter()
        .rev()
        .find_map(|message| message.timestamp)
        .is_some_and(|timestamp| (now - timestamp).whole_seconds() >= CACHE_GUARD_AGE_SECS);
    let mut tokens_after: Option<Vec<usize>> = None;

    let mut planned = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for (index, message) in messages.iter().enumerate() {
        for block in &message.content {
            let ContentBlock::ToolResult {
                tool_use_id, content, ..
            } = block
            else {
                continue;
            };
            if block.tool_result_failed() || already.contains_key(tool_use_id) || !seen.insert(tool_use_id.as_str()) {
                continue;
            }
            let Some((name, _)) = uses.get(tool_use_id.as_str()) else {
                continue;
            };
            let Some(kind) = prune_kind(
                index,
                messages.len(),
                name,
                tool_use_id,
                content,
                &reads,
                &reads_by_id,
                &newest_by_key,
                &newest_complete_by_path,
            ) else {
                continue;
            };
            if !aged {
                let suffix_tokens = tokens_after.get_or_insert_with(|| {
                    let mut totals = vec![0usize; messages.len() + 1];
                    for pos in (0..messages.len()).rev() {
                        totals[pos] = totals[pos + 1].saturating_add(message_token_count(&messages[pos]));
                    }
                    totals
                });
                if suffix_tokens[index + 1] > CACHE_GUARD_TOKENS {
                    continue;
                }
            }
            planned.push((tool_use_id.clone(), kind));
        }
    }
    planned
}

fn tool_uses(messages: &[Message]) -> HashMap<&str, (&str, &serde_json::Value)> {
    let mut uses = HashMap::new();
    for message in messages {
        for block in &message.content {
            if let ContentBlock::ToolUse { id, name, input, .. } = block {
                uses.insert(id.as_str(), (name.as_str(), input));
            }
        }
    }
    uses
}

fn read_observations<'a>(
    messages: &'a [Message],
    uses: &HashMap<&'a str, (&'a str, &'a serde_json::Value)>,
) -> Vec<ReadObservation<'a>> {
    let mut reads = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        for block in &message.content {
            let ContentBlock::ToolResult {
                tool_use_id, content, ..
            } = block
            else {
                continue;
            };
            if block.tool_result_failed() {
                continue;
            }
            let Some((name, input)) = uses.get(tool_use_id.as_str()) else {
                continue;
            };
            if *name != "read" {
                continue;
            }
            let key = read_key(input);
            let complete = key.1 == ReadForm::Whole && read_result_is_complete(content);
            reads.push(ReadObservation {
                index,
                tool_use_id: tool_use_id.as_str(),
                key,
                complete,
            });
        }
    }
    reads
}

#[allow(clippy::too_many_arguments)]
fn prune_kind(
    index: usize,
    message_count: usize,
    name: &str,
    tool_use_id: &str,
    content: &str,
    reads: &[ReadObservation<'_>],
    reads_by_id: &HashMap<&str, usize>,
    newest_by_key: &HashMap<ReadKey<'_>, usize>,
    newest_complete_by_path: &HashMap<&str, usize>,
) -> Option<PruneKind> {
    if name == "read" {
        let observation = reads_by_id.get(tool_use_id).map(|&obs_idx| &reads[obs_idx])?;
        let newer_same_key = newest_by_key
            .get(&observation.key)
            .is_some_and(|latest| *latest > index);
        let newer_complete_same_path = observation.key.1 != ReadForm::Raw
            && newest_complete_by_path
                .get(observation.key.0)
                .is_some_and(|latest| *latest > index);
        if newer_same_key || newer_complete_same_path {
            return Some(PruneKind::Superseded);
        }
        return None;
    }
    if message_count.saturating_sub(index + 1) < USELESS_MIN_NEWER_MESSAGES {
        return None;
    }
    if content.trim() == NO_OUTPUT_RESULT || (name == "agentgrep" && is_agentgrep_zero_match(content)) {
        return Some(PruneKind::Useless);
    }
    None
}

/// File path and call form of a `read` tool input.
fn read_key(input: &serde_json::Value) -> ReadKey<'_> {
    let file_path = input
        .get("file_path")
        .or_else(|| input.get("path"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let (path, form) = split_selector(file_path);
    let paged = input.get("start_line").is_some_and(|value| !value.is_null())
        || input.get("end_line").is_some_and(|value| !value.is_null())
        || input.get("offset").is_some_and(|value| !value.is_null())
        || input.get("limit").is_some_and(|value| !value.is_null());
    let form = if paged && form == ReadForm::Whole {
        ReadForm::Ranged
    } else {
        form
    };
    (path, form)
}

/// Split a `:selector` suffix off a path, mirroring `read`'s selector grammar.
///
/// Only the text after the last colon is inspected, so `f.rs:raw:50-100` keys
/// as path `f.rs:raw` with a range form. That is still a distinct key from the
/// plain read, which is all pruning needs.
fn split_selector(file_path: &str) -> (&str, ReadForm) {
    if file_path.contains("://") {
        return (file_path, ReadForm::Whole);
    }
    let Some(colon) = file_path.rfind(':') else {
        return (file_path, ReadForm::Whole);
    };
    let path = &file_path[..colon];
    let selector = &file_path[colon + 1..];
    if path.is_empty() {
        return (file_path, ReadForm::Whole);
    }
    match parse_selector(selector) {
        Some(form) => (path, form),
        None => (file_path, ReadForm::Whole),
    }
}

fn parse_selector(selector: &str) -> Option<ReadForm> {
    if selector == "raw" {
        return Some(ReadForm::Raw);
    }
    if selector.is_empty() {
        return None;
    }
    if selector.split(',').all(is_range_spec) {
        return Some(ReadForm::Ranged);
    }
    None
}

/// `N`, `N-M`, `N+K`, `N-`, or `-N` (all 1-based).
fn is_range_spec(spec: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    if digits(spec) {
        return true;
    }
    if let Some(rest) = spec.strip_prefix('-') {
        return digits(rest);
    }
    if let Some((start, end)) = spec.split_once('-') {
        return digits(start) && (end.is_empty() || digits(end));
    }
    if let Some((start, count)) = spec.split_once('+') {
        return digits(start) && digits(count);
    }
    false
}

fn read_result_is_complete(content: &str) -> bool {
    !content.contains("more lines (use") && !content.contains("more lines in file. Use :")
}

/// Whether an `agentgrep` result reported no matches at all.
///
/// The rendering lives in the `agentgrep` crate and tool; these are the three
/// zero-result shapes they produce. What was searched may follow the first two.
fn is_agentgrep_zero_match(content: &str) -> bool {
    let mut lines = content.trim_end().lines().map(str::trim_end);
    let Some(first) = lines.next() else {
        return false;
    };
    let Some(second) = lines.next() else {
        return first == "top results: 0 files, 0 regions";
    };
    let nothing = first.starts_with("query: ") && matches!(second, "matches: 0 in 0 files" | "top files: 0");
    match lines.next_back() {
        None => nothing || second == "top results: 0 files, 0 regions",
        Some(last) if nothing => last.starts_with("searched: "),
        Some(last) => last == "top results: 0 files, 0 regions",
    }
}

/// Whether `message` opens a turn the provider can start its context on.
///
/// A `<system-reminder>` message (a stored turn context or memory summary) is
/// the harness speaking inside a turn, not the start of one.
pub fn is_turn_start(message: &Message) -> bool {
    is_turn_start_content(&message.role, &message.content)
}

/// [`is_turn_start`] over a role and its blocks, so a stored message is judged
/// by the same rule.
pub fn is_turn_start_content(role: &Role, content: &[ContentBlock]) -> bool {
    let first_text = content.iter().find_map(|block| match block {
        ContentBlock::Text { text, .. } => Some(text.as_str()),
        _ => None,
    });
    matches!(role, Role::User)
        && first_text.is_some_and(|text| !text.trim_start().starts_with("<system-reminder>"))
        && !content
            .iter()
            .any(|block| matches!(block, ContentBlock::ToolResult { .. }))
}

#[cfg(test)]
mod tests {
    use super::is_agentgrep_zero_match;

    #[test]
    fn a_search_that_found_nothing_is_told_from_one_that_did() {
        for nothing in [
            "query: x\nmatches: 0 in 0 files",
            "query: x\nmatches: 0 in 0 files\n\nsearched: 12 files; left out: hidden (`hidden`) files",
            "query: x\ntop files: 0\n\nsearched: 0 files; none fits glob `*.ts`",
            "top results: 0 files, 0 regions",
        ] {
            assert!(is_agentgrep_zero_match(nothing), "{nothing}");
        }
        for found in [
            "query: x\nmatches: 1 in 1 files\n\na.txt\n  @ 1 searched: x",
            "query: x\ntop files: 1\n\n1. a.txt",
        ] {
            assert!(!is_agentgrep_zero_match(found), "{found}");
        }
    }
}
