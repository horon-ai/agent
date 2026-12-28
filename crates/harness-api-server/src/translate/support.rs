//! Small helpers shared by the translation arms.

use super::BridgeState;
use serde::Deserialize;
use serde_json::Value;

/// Requests the daemon only accepts on an attached (subscribed) connection.
///
/// `peek_session` and `list_sessions` are deliberately absent: they are served
/// from stored records precisely so a client can look around before attaching.
pub(crate) const REQUIRES_ATTACH: &[&str] = &[
    "runtime_command",
    "detach_session",
    "configure_tools",
    "list_tools",
    "tool_result",
    "send_message",
    "cancel",
    "soft_interrupt",
    "cancel_soft_interrupts",
    "background_tool",
    "clear",
    "rewind",
    "rewind_undo",
    "get_history",
    "list_models",
    "set_model",
    "set_reasoning_effort",
    "compact",
    "rename_session",
    "set_initial_title",
    "set_session_saved",
    "get_effective_settings",
    "get_runtime_info",
    "fork_session",
    "fork_session_at",
    "transfer_session",
    "read_file",
    "find_files",
    "search_text",
    "file_status",
    // An operator edit writes the attached session's stored list; a connection
    // that never attached has no session whose list it could be editing.
    "set_todo_status",
    "approval_ack",
    "failover_ack",
    "permission_response",
    "ask_response",
    "configure_a2ui",
    "a2ui_event",
    "cancel_turn",
    "cancel_tool_call",
    "cancel_background_terminal",
    "list_background_work",
];

impl BridgeState {
    /// Whether a client request is still waiting for the daemon to answer `id`.
    pub(crate) fn awaits_reply(&self, id: u64) -> bool {
        self.pending_simple.iter().any(|(pending, ..)| *pending == id)
            || self
                .pending_attaches
                .iter()
                .any(|attach| attach.subscribe_id == id || attach.state_id == id)
    }
}

/// Whether translating this daemon event may perform synchronous file I/O.
///
/// Keep in sync with the arms of `BridgeState::legacy_event_to_api` that read
/// persisted session records or side-panel files. Everything else is pure
/// in-memory translation and must not pay for `block_in_place`.
pub fn legacy_event_may_block(event: &Value) -> bool {
    matches!(event["type"].as_str(), Some("state" | "split_response" | "history"))
}

/// Serializes every test that changes `HORON_HOME` or the store it reads.
///
/// The store resolves its directory from the process environment, so two tests
/// running at once would read each other's sessions.
#[cfg(test)]
pub(crate) fn horon_agent_home_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Debug, Clone)]
pub(crate) struct PendingAttach {
    pub(crate) subscribe_id: u64,
    pub(crate) state_id: u64,
    pub(crate) catalog_id: u64,
    pub(crate) api_id: u64,
    pub(crate) requested_session: Option<String>,
    pub(crate) create_dir: Option<String>,
}

/// What is wrong with a request whose field has the wrong type or an unknown
/// value. Read as JSON it would be dropped or forwarded, and the daemon's
/// refusal names no request, so the caller would wait forever. A field left out
/// keeps the handling each request has for it, except where that would drop
/// messages or run a turn nobody asked for.
pub(crate) fn malformed(request: &Value) -> Option<String> {
    let needed = match request["req"].as_str() {
        Some("rewind") => Some("message_index"),
        Some("send_message" | "soft_interrupt") => Some("content"),
        _ => None,
    };
    if let Some(needed) = needed.filter(|field| request[*field].is_null()) {
        return Some(format!("missing field `{needed}`"));
    }
    let error = horon_agent_harness_api::ApiRequest::deserialize(request).err()?;
    let message = error.to_string();
    (!message.starts_with("missing field")).then_some(message)
}

/// Why this connection cannot carry a request for the session it names.
///
/// The daemon applies a request to the session its connection is on when the
/// request arrives. A create or an attach that is still on the wire moves the
/// connection first, so a request for the old session would reach the new one.
pub(crate) fn misaddressed(state: &BridgeState, request: &Value) -> Option<String> {
    let requested = request["session_id"].as_str().filter(|id| !id.is_empty())?;
    let attached = state.session_id.as_deref();
    if let Some(attached) = attached.filter(|attached| *attached != requested) {
        return Some(format!(
            "this connection is attached to `{attached}`, not `{requested}`; attach to it first or use another connection"
        ));
    }
    state
        .pending_attaches
        .iter()
        .find_map(|attach| match &attach.requested_session {
            Some(next) if next != requested => Some(format!("`{next}`")),
            // A client may send its first message without waiting for the id.
            None if attached.is_some() => Some("a new session".to_string()),
            _ => None,
        })
        .map(|next| {
            format!("this connection is moving to {next}; use one connection for each session you run at the same time")
        })
}

/// Why `create_session` cannot work in the directory it names.
///
/// The daemon would accept the path and every tool of the session would then
/// fail one by one, or resolve a relative path against the daemon's own
/// directory. A path this process may not look at is left to the daemon.
pub(crate) fn refused_working_dir(request: &Value) -> Option<String> {
    let dir = request["working_dir"].as_str()?;
    let path = std::path::Path::new(dir);
    if !path.is_absolute() {
        return Some(format!("working_dir must be an absolute path, got `{dir}`"));
    }
    match std::fs::metadata(path) {
        Ok(metadata) if !metadata.is_dir() => Some(format!("working_dir is not a directory: {dir}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Some(format!("working_dir does not exist: {dir}"))
        }
        _ => None,
    }
}

/// Populate `working_dir` or `target_session_id` on a subscribe frame and return the directory for `create_session`.
pub(crate) fn apply_session_subscribe_target(
    subscribe: &mut Value,
    request: &Value,
    is_create: bool,
) -> Option<String> {
    if is_create {
        subscribe["fresh_session"] = serde_json::json!(true);
        if let Some(prompt) = request["system_prompt"].as_str() {
            subscribe["system_prompt"] = serde_json::json!(prompt);
        }
        let working_dir = match request["working_dir"].as_str() {
            Some(dir) => Some(dir.to_string()),
            None => match std::env::current_dir() {
                Ok(dir) => Some(dir.display().to_string()),
                Err(error) => {
                    horon_agent_base::logging::warn(&format!("create_session could not read current_dir: {error}"));
                    None
                }
            },
        };
        subscribe["working_dir"] = serde_json::json!(working_dir);
        working_dir
    } else if let Some(target) = request["session_id"].as_str() {
        // The daemon owns both live and persisted session roots. Empty panels
        // have no file yet, and a cached disk cwd may be older than the live Agent.
        subscribe["target_session_id"] = serde_json::json!(target);
        None
    } else {
        None
    }
}
