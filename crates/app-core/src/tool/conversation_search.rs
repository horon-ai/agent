#![cfg_attr(test, allow(clippy::await_holding_lock))]

//! Conversation search tool - RAG for compacted conversation history

use super::{Tool, ToolContext, ToolOutput};
use crate::message::{Message, Role};
use crate::session::Session;
use anyhow::Result;
use async_trait::async_trait;
use horon_agent_session_types::{SessionSearchQueryProfile, score_session_search_text_match};
use horon_agent_tool_types::ToolVerdict;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchInput {
    /// Search query (keyword search)
    #[serde(default)]
    query: Option<String>,

    /// Get specific turns by range
    #[serde(default)]
    turns: Option<TurnRange>,

    /// Get stats about conversation
    #[serde(default)]
    stats: Option<bool>,

    #[serde(default)]
    #[allow(dead_code)]
    intent: Option<String>,

    #[serde(default)]
    #[allow(dead_code)]
    accept_large_output: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TurnRange {
    start: usize,
    end: usize,
}

pub struct ConversationSearchTool;

#[async_trait]
impl Tool for ConversationSearchTool {
    fn name(&self) -> &str {
        "conversation_search"
    }

    fn description(&self) -> &str {
        "Search conversation history."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "query": {
                    "type": "string",
                    "description": "Search query."
                },
                "turns": {
                    "type": "object",
                    "properties": {
                        "start": {"type": "integer", "description": "Start turn."},
                        "end": {"type": "integer", "description": "End turn."}
                    },
                    "required": ["start", "end"],
                    "description": "Turn range."
                },
                "stats": {
                    "type": "boolean",
                    "description": "Return stats."
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let params: SearchInput = serde_json::from_value(input)?;
        let session = Session::load(&ctx.session_id).ok();
        let session_messages = session.as_ref().and_then(history);
        if session_messages.is_none() {
            crate::logging::warn(&format!(
                "[tool:conversation_search] failed to load session history for session {}",
                ctx.session_id
            ));
        }

        let mut output = String::new();

        // Handle stats request
        if params.stats == Some(true) {
            let messages = session_messages.as_deref().unwrap_or(&[]);
            match &session {
                Some(session) => output.push_str(&stats(session, messages.len())),
                None => output.push_str("This session has no stored history yet.\n"),
            }
        }

        // Handle keyword search
        if let Some(query) = params.query {
            let trimmed = query.trim();
            if trimmed.is_empty() {
                return Ok(ToolOutput::new("Query cannot be empty.")
                    .with_title("conversation_search")
                    .with_verdict(ToolVerdict::Failed));
            }
            let messages = session_messages.as_deref().unwrap_or(&[]);
            let mut results = search_messages(messages, trimmed);
            let by_words = results.is_empty();
            if by_words {
                results = search_words(messages, trimmed);
            }

            if results.is_empty() {
                output.push_str(&format!("## Search Results\n\nNo results found for '{}'\n", trimmed));
            } else {
                output.push_str(&format!(
                    "## Search Results for '{}'\n\nFound {} matches{}:\n\n",
                    trimmed,
                    results.len(),
                    if by_words {
                        " for its words, best first; nothing has the whole phrase"
                    } else {
                        ""
                    }
                ));

                for result in results.iter().take(10) {
                    let role = match result.role {
                        Role::User => "User",
                        Role::Assistant => "Assistant",
                    };
                    output.push_str(&format!("**Turn {} ({}):**\n{}\n\n", result.turn, role, result.snippet));
                }

                if results.len() > 10 {
                    crate::logging::warn(&format!(
                        "[tool:conversation_search] truncating displayed search results for session {} query={} total_results={}",
                        ctx.session_id,
                        query,
                        results.len()
                    ));
                    output.push_str(&format!("... and {} more results\n", results.len() - 10));
                }
            }
        }

        // Handle turn range request
        if let Some(range) = params.turns {
            let turns = session_messages.as_deref().map(|messages| {
                messages
                    .iter()
                    .skip(range.start)
                    .take(range.end.saturating_sub(range.start))
                    .collect::<Vec<_>>()
            });

            if turns.as_ref().map(|t| t.is_empty()).unwrap_or(true) {
                output.push_str(&format!(
                    "## Turns {}-{}\n\nNo turns found in that range.\n",
                    range.start, range.end
                ));
            } else if let Some(turns) = turns {
                output.push_str(&format!("## Turns {}-{}\n\n", range.start, range.end));

                for (idx, msg) in turns.iter().enumerate() {
                    let turn_num = range.start + idx;
                    let role = match msg.role {
                        Role::User => "User",
                        Role::Assistant => "Assistant",
                    };

                    output.push_str(&format!("**Turn {} ({}):**\n", turn_num, role));

                    for block in &msg.content {
                        match block {
                            crate::message::ContentBlock::Text { text, .. } => {
                                // Truncate very long messages
                                if text.len() > 1000 {
                                    output.push_str(crate::util::truncate_str(text, 1000));
                                    output.push_str("... (truncated)\n");
                                } else {
                                    output.push_str(text);
                                    output.push('\n');
                                }
                            }
                            crate::message::ContentBlock::ToolUse { name, .. } => {
                                output.push_str(&format!("[Tool call: {}]\n", name));
                            }
                            crate::message::ContentBlock::ToolResult { content, .. } => {
                                let preview = if content.len() > 200 {
                                    format!("{}...", crate::util::truncate_str(content, 200))
                                } else {
                                    content.clone()
                                };
                                output.push_str(&format!("[Tool result: {}]\n", preview));
                            }
                            crate::message::ContentBlock::Reasoning { .. }
                            | crate::message::ContentBlock::ReasoningTrace { .. }
                            | crate::message::ContentBlock::AnthropicThinking { .. }
                            | crate::message::ContentBlock::OpenAIReasoning { .. }
                            | crate::message::ContentBlock::ToolReference { .. }
                            | crate::message::ContentBlock::ProviderNative { .. } => {}
                            crate::message::ContentBlock::Image { .. } => {
                                output.push_str("[Image]\n");
                            }
                            crate::message::ContentBlock::Audio { .. } => {
                                output.push_str("[audio]\n");
                            }
                            crate::message::ContentBlock::OpenAICompaction { .. } => {
                                output.push_str("[OpenAI native compaction]\n");
                            }
                            a2ui @ crate::message::ContentBlock::A2ui { .. } => {
                                if let Some(card) = a2ui.a2ui_text_card() {
                                    output.push_str(&card);
                                    output.push('\n');
                                }
                            }
                        }
                    }
                    output.push('\n');
                }
            }
        }

        if output.is_empty() {
            return Ok(ToolOutput::new(
                "Please provide a 'query' to search, 'turns' range to retrieve, \
                 or 'stats': true to see conversation statistics.",
            )
            .with_title("conversation_search")
            .with_verdict(ToolVerdict::Failed));
        }

        Ok(ToolOutput::new(output).with_title("conversation_search"))
    }
}

/// Search result from conversation history
struct SearchResult {
    turn: usize,
    role: Role,
    snippet: String,
}

/// What the stored session says about itself. The registry a tool is built with
/// keeps no session's token counts, so nothing here is read from it.
fn stats(session: &Session, total: usize) -> String {
    let active = session.active_context();
    let mut stats = format!(
        "## Conversation Stats\n\n\
         - Total turns: {total}\n\
         - Active messages in context: {}\n\
         - Has summary: {}\n",
        active.len(),
        session.compaction_for_active_context().is_some(),
    );
    let last_request = active
        .iter()
        .rev()
        .find_map(|message| message.token_usage.as_ref()?.prompt_tokens);
    if let Some(tokens) = last_request {
        stats.push_str(&format!("- Tokens in the last request: {tokens}\n"));
    }
    stats
}

fn history(session: &Session) -> Option<Vec<Message>> {
    Some(
        session
            .history_messages()
            .ok()?
            .into_iter()
            .map(|msg| msg.to_message())
            .collect(),
    )
}

fn search_messages(messages: &[Message], query: &str) -> Vec<SearchResult> {
    let query_lower = query.to_lowercase();
    let mut results = Vec::new();

    for (idx, msg) in messages.iter().enumerate() {
        let text = message_to_text(msg);
        let lower = text.to_lowercase();
        if lower.contains(&query_lower) {
            let snippet = snippet_from_lower(&text, &lower, &query_lower);
            results.push(SearchResult {
                turn: idx,
                role: msg.role.clone(),
                snippet,
            });
        }
    }

    results
}

/// The messages that hold the words of `query` apart from each other, scored as
/// `session_search` scores them.
fn search_words(messages: &[Message], query: &str) -> Vec<SearchResult> {
    let query = SessionSearchQueryProfile::new(query);
    let mut results: Vec<(f64, SearchResult)> = messages
        .iter()
        .enumerate()
        .filter_map(|(turn, msg)| {
            let found = score_session_search_text_match(&message_to_text(msg), &query)?;
            let result = SearchResult {
                turn,
                role: msg.role.clone(),
                snippet: found.snippet,
            };
            Some((found.score, result))
        })
        .collect();
    results.sort_by(|(one, _), (other, _)| other.total_cmp(one));
    results.into_iter().map(|(_, result)| result).collect()
}

fn message_to_text(msg: &Message) -> String {
    msg.content
        .iter()
        .filter_map(|block| match block {
            crate::message::ContentBlock::Text { text, .. } => Some(text.clone()),
            crate::message::ContentBlock::ToolResult { content, .. } => Some(content.clone()),
            crate::message::ContentBlock::OpenAICompaction { .. } => Some("[OpenAI native compaction]".to_string()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Build a snippet around the first match of `query` in `lower`, which must be
/// `text.to_lowercase()`: the exact copy the search matched against, so a hit
/// found by the search (including context-sensitive final sigma) is always
/// found here too.
fn snippet_from_lower(text: &str, lower: &str, query: &str) -> String {
    let Some(pos) = lower.find(query) else {
        return text.chars().take(100).collect();
    };
    let (match_start, match_end) = map_lower_range(text, pos, pos + query.len());
    // 50 bytes of context each side, widened to whole characters so the
    // slice never splits a multi-byte char like '·'.
    let mut start = match_start.saturating_sub(50);
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (match_end + 50).min(text.len());
    while !text.is_char_boundary(end) {
        end += 1;
    }
    let mut snippet = text[start..end].to_string();
    if start > 0 {
        snippet = format!("...{}", snippet);
    }
    if end < text.len() {
        snippet = format!("{}...", snippet);
    }
    snippet
}

/// Map the byte range `lo..hi` of `text.to_lowercase()` back to a byte range
/// of `text` covering the same characters.
///
/// `str::to_lowercase` lowercases each char like `char::to_lowercase`, except
/// 'Σ', which becomes 'σ' or word-final 'ς'. Both are 2 bytes, so each char's
/// lowercased byte length can be computed on its own. Walking `text` while
/// summing those lengths gives the mapping with O(1) extra memory, and the
/// walk stops as soon as it passes the end of the match.
fn map_lower_range(text: &str, lo: usize, hi: usize) -> (usize, usize) {
    let mut lower_offset = 0;
    let mut start = None;
    for (idx, ch) in text.char_indices() {
        if lower_offset >= hi {
            return (start.unwrap_or(idx), idx);
        }
        let lowered_len: usize = ch.to_lowercase().map(char::len_utf8).sum();
        if start.is_none() && lower_offset + lowered_len > lo {
            start = Some(idx);
        }
        lower_offset += lowered_len;
    }
    (start.unwrap_or(text.len()), text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_whose_words_stand_apart_still_finds_the_message() {
        let messages = [
            Message::user("배포는 금요일에 하지 않기로 했어요"),
            Message::user("The payment client gives up after a timeout of 30 seconds"),
            Message::user("금요일 회의는 취소예요"),
        ];
        let turns = |found: Vec<SearchResult>| found.iter().map(|result| result.turn).collect::<Vec<_>>();
        assert!(search_messages(&messages, "금요일 배포").is_empty());
        assert_eq!(turns(search_words(&messages, "금요일 배포")), [0]);
        assert_eq!(turns(search_words(&messages, "timeout payment")), [1]);
        assert!(search_words(&messages, "nothing like this").is_empty());
    }

    #[test]
    fn stats_count_the_session_itself() {
        let _guard = crate::storage::lock_test_env();
        let home = tempfile::tempdir().expect("home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        let mut session = Session::create_with_id("session_stats".into(), None, None);
        for text in ["one", "two"] {
            let text = text.to_owned();
            session.add_message(
                Role::User,
                vec![crate::message::ContentBlock::Text {
                    text,
                    cache_control: None,
                }],
            );
        }
        let report = stats(&session, session.active_context().len());
        match previous {
            Some(home) => crate::env::set_var("HORON_HOME", home),
            None => crate::env::remove_var("HORON_HOME"),
        }
        assert!(
            report.contains("Total turns: 2") && report.contains("Active messages in context: 2"),
            "{report}"
        );
    }
}
