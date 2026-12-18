//! Resolve a session id prefix before a session-addressed request is translated.
//!
//! The harness API takes an existing session id in eight requests. An operator
//! pasting a unique leading part of an id should not have to paste all of it, so
//! this step rewrites the request to the full id first. It runs in the bridge
//! rather than the daemon because the bridge already enumerates stored sessions
//! for `list_sessions`, and because the legacy daemon protocol has no prefix
//! concept to extend.
//!
//! Nothing here changes a request that already names a session the connection
//! knows. An id the caller sent verbatim keeps travelling untouched, so the
//! daemon's own unknown-session answer is unchanged for every real id, and only
//! a query that names no session on disk is a candidate for prefix matching.

use horon_agent_base::session_prefix::SessionPrefixError;
use horon_agent_harness_api::{ApiEvent, ErrorCode, ServerFrame, StoreErrorDetail};
use serde_json::{Value, json};

/// Requests that take an existing session id. A new session (`create_session`)
/// has no id to resolve, and a request addressed to the attached session is
/// covered by the exact-id check below.
const SESSION_ADDRESSED: &[&str] = &[
    "attach_session",
    "fork_session",
    "fork_session_at",
    "transfer_session",
    "rewind",
    "export_session_markdown",
    "peek_session",
    "archive_session",
    "restore_session",
];

/// Rewrite `request["session_id"]` to the full id it names, or answer locally.
///
/// Returns `Some(frame)` only when the request must be answered here: an
/// ambiguous prefix, or a prefix too short to identify anything. `None` means
/// the request continues, rewritten or untouched.
///
/// `attached` is this connection's session and `known` is every id the daemon
/// has reported. A live session that was never persisted exists only in those
/// two, so they take part in the match.
///
/// The candidates of an ambiguous prefix travel in `details` under the existing
/// `unknown_session` code, because `ErrorCode` keeps its five stable values for
/// older clients. A client that wants to distinguish the case reads
/// `details.store_code == "ambiguous_session"`.
pub(crate) fn resolve(request: &mut Value, attached: Option<&str>, known: &[String]) -> Option<ServerFrame> {
    let req = request["req"].as_str()?;
    if !SESSION_ADDRESSED.contains(&req) {
        return None;
    }
    let reply_to = request["id"].as_u64().unwrap_or(0);
    let query = request["session_id"].as_str()?.to_string();
    if query.is_empty() || attached == Some(query.as_str()) || known.contains(&query) {
        return None;
    }

    let mut candidates: Vec<String> = horon_agent_base::session_prefix::stored_session_id_prefix_matches(&query);
    for id in attached.into_iter().chain(known.iter().map(String::as_str)) {
        if id.starts_with(&query) && !candidates.iter().any(|seen| seen.as_str() == id) {
            candidates.push(id.to_string());
        }
    }

    match horon_agent_base::session_prefix::choose_session_prefix_match(&query, candidates) {
        Ok(full_id) => {
            request["session_id"] = json!(full_id);
            None
        }
        Err(SessionPrefixError::Ambiguous { candidates }) => {
            let message = format!(
                "session id prefix `{query}` matches {} sessions: {}; send a longer prefix or a full id",
                candidates.len(),
                candidates.join(", ")
            );
            Some(ServerFrame::reply(
                reply_to,
                ApiEvent::Error {
                    code: ErrorCode::UnknownSession,
                    message,
                    details: Some(StoreErrorDetail {
                        store_code: "ambiguous_session".into(),
                        retryable: false,
                        accepted_ids: candidates,
                        retry_cursor: None,
                        conflict_heads: Vec::new(),
                    }),
                },
            ))
        }
        Err(SessionPrefixError::TooShort) => Some(ServerFrame::reply(
            reply_to,
            ApiEvent::Error {
                code: ErrorCode::InvalidRequest,
                message: SessionPrefixError::TooShort.to_string(),
                details: None,
            },
        )),
        // No stored session starts with this query. Leave the request as it is
        // so the daemon answers with its own unknown-session error, which is the
        // answer an operator already knows how to read.
        Err(SessionPrefixError::NotFound) => None,
    }
}

impl crate::translate::BridgeState {
    /// Rewrite a session id prefix to the full id it names.
    ///
    /// Returns a frame only when the request must be answered here: an
    /// ambiguous prefix, or a prefix too short to identify anything. A request
    /// that already names a session this connection knows is untouched, so the
    /// daemon's own unknown-session answer is unchanged for every real id.
    pub fn resolve_session_prefix(&self, request: &mut Value) -> Option<ServerFrame> {
        resolve(request, self.session_id.as_deref(), &self.known_sessions)
    }
}
