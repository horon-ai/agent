//! `peek_session`: the last messages of a session, read from its original.

use super::{ApiEvent, BridgeState, HistoryMessage, Outbound, ServerFrame};
use crate::message_content::{answer_without_reasoning, flatten_content, is_conversation};
use serde_json::Value;

/// How many messages a peek returns when the client names no limit.
///
/// Enough to recognise a conversation, small enough to stay cheap.
const PEEK_LIMIT: u64 = 12;

/// Answered from the stored session rather than the daemon: the legacy
/// protocol can only speak about the attached session, and attaching merely to
/// read it would disturb the very thing being previewed.
pub(crate) fn reply(request: &Value, api_id: u64) -> Vec<Outbound> {
    let session_id = request["session_id"].as_str().unwrap_or("");
    let limit = request["limit"].as_u64().unwrap_or(PEEK_LIMIT) as usize;
    let messages = if BridgeState::canonical_layout(session_id) {
        match crate::replication::tail(session_id, limit) {
            Ok(messages) => messages,
            Err(error) => return BridgeState::store_error_reply(api_id, &error),
        }
    } else {
        legacy_tail(session_id, limit)
    };
    vec![Outbound::Reply(ServerFrame::reply(
        api_id,
        ApiEvent::History {
            session_id: session_id.to_string(),
            messages,
            images: Vec::new(),
        },
    ))]
}

/// The last `limit` messages of a single-file record.
///
/// Content blocks are flattened to their text, which is what a preview
/// wants: a reader glancing at another session needs the words, not the
/// tool-call structure around them.
fn legacy_tail(session_id: &str, limit: usize) -> Vec<HistoryMessage> {
    let Some(path) = BridgeState::session_record_path(session_id) else {
        return vec![];
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return vec![];
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return vec![];
    };
    let Some(messages) = value["messages"].as_array() else {
        return vec![];
    };
    messages
        .iter()
        .rev()
        .filter_map(|message| {
            let role = message["role"].as_str()?;
            // Only the conversation: a preview of tool traffic would be
            // noise where the point is to recognise which conversation
            // this is.
            if role != "user" && role != "assistant" {
                return None;
            }
            let content = flatten_content(&message["content"]);
            is_conversation(&content).then(|| HistoryMessage {
                response_stats: None,
                role: role.to_string(),
                content,
                answer: answer_without_reasoning(&message["content"]),
                message_id: message["id"].as_str().map(str::to_string),
                tool: None,
            })
        })
        .take(limit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}
