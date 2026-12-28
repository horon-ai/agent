//! Per-session approval mode chosen by the ACP connection that drives a session.
//!
//! An editor can switch between "ask before shell and network calls" and "never
//! ask" while a session is open, without touching the daemon configuration. The
//! choice is owned by the connection that made it, the same way
//! [`super::ask_bridge`] and [`super::permission_bridge`] installations are: a
//! token guards every clear, and the lifecycle withdraws the entry on that
//! connection's disconnect or re-subscribe.
//!
//! The override applies only to turns the owning connection started
//! ([`super::acp_session::turn_owned_by`]). A desktop or daemon turn on the same
//! session keeps the configured mode, and so does every turn after the ACP
//! connection drops.
//!
//! Only `off` and `write` are accepted. The editor's two modes are "never ask"
//! and "ask before shell, network and file-mutating calls", and those map onto
//! the daemon's `off` and `write`. `all` is a third, stricter mode that asks
//! about calls with no file to approve; an editor has no UI for those questions,
//! so mapping it would show the user a prompt they cannot answer.

use super::acp_session;
use super::run_approval::rank;
use crate::config::ApprovalMode;
use crate::protocol::ServerEvent;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

/// The refusal a connection without an ACP installation gets for this request.
pub(crate) const NOT_ACP_MESSAGE: &str = "This request is only served on an ACP bridge connection";

struct Installed {
    token: u64,
    connection_id: String,
    mode: ApprovalMode,
}

fn registry() -> &'static Mutex<HashMap<String, Installed>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, Installed>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock() -> MutexGuard<'static, HashMap<String, Installed>> {
    registry().lock().unwrap_or_else(PoisonError::into_inner)
}

/// Parse a mode an ACP client asked for.
pub(crate) fn parse_acp_mode(value: &str) -> Result<ApprovalMode, String> {
    match ApprovalMode::parse(value) {
        Some(mode @ (ApprovalMode::Off | ApprovalMode::Write)) => Ok(mode),
        Some(ApprovalMode::Yolo | ApprovalMode::All) => Err(format!(
            "approval mode `{value}` is not available to ACP sessions; use `off` or `write`"
        )),
        None => Err(format!("unknown approval mode `{value}`; use `off` or `write`")),
    }
}

/// Record `mode` for `session_id`, owned by `connection_id`.
///
/// Replaces any previous entry and returns the token a later [`clear`] must
/// present.
pub(crate) fn set(session_id: &str, connection_id: &str, mode: ApprovalMode) -> u64 {
    static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);
    let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
    lock().insert(
        session_id.to_string(),
        Installed {
            token,
            connection_id: connection_id.to_string(),
            mode,
        },
    );
    token
}

/// Withdraw an entry, but only the one this token created.
pub(crate) fn clear(session_id: &str, token: u64) {
    let mut installed = lock();
    if installed.get(session_id).is_some_and(|entry| entry.token == token) {
        installed.remove(session_id);
    }
}

/// The mode the running turn in `session_id` must use instead of the
/// configured one, if any.
///
/// `None` unless the turn was started by the connection that set the mode.
pub(crate) fn get(session_id: &str) -> Option<ApprovalMode> {
    let (connection_id, mode) = {
        let installed = lock();
        let entry = installed.get(session_id)?;
        (entry.connection_id.clone(), entry.mode)
    };
    acp_session::turn_owned_by(session_id, &connection_id).then(|| {
        let managed = crate::config::Config::managed_file_for("tools.approval_mode").is_some();
        within_policy(mode, managed.then(|| crate::config::config().tools.approval_mode))
    })
}

/// `mode`, or the administrator's when that one asks more often.
fn within_policy(mode: ApprovalMode, managed: Option<ApprovalMode>) -> ApprovalMode {
    managed.filter(|managed| rank(*managed) > rank(mode)).unwrap_or(mode)
}

/// Whether any entry exists for `session_id`, whoever owns the running turn.
#[cfg(test)]
pub(crate) fn is_installed(session_id: &str) -> bool {
    lock().contains_key(session_id)
}

/// Serve one `set_session_approval_mode` request for a connection.
///
/// `acp_attached` is whether this connection holds the ACP installation for
/// `session_id`; `installation` is the connection's own record of the entry it
/// set, which this updates. `None` clears the override so the configured mode
/// applies again.
pub(crate) fn handle_request(
    id: u64,
    mode: Option<String>,
    session_id: &str,
    connection_id: &str,
    acp_attached: bool,
    installation: &mut Option<(String, u64)>,
) -> ServerEvent {
    let error = |message: String| ServerEvent::Error {
        id,
        message,
        retry_after_secs: None,
    };
    if !acp_attached {
        return error(NOT_ACP_MESSAGE.to_string());
    }
    let parsed = match mode.as_deref().map(parse_acp_mode).transpose() {
        Ok(parsed) => parsed,
        Err(message) => return error(message),
    };
    if let Some((session, token)) = installation.take() {
        clear(&session, token);
    }
    if let Some(mode) = parsed {
        *installation = Some((session_id.to_string(), set(session_id, connection_id, mode)));
    }
    ServerEvent::Ack { id }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    #[test]
    fn an_editor_may_ask_more_often_than_the_administrator_wants_but_not_less() {
        use ApprovalMode::{All, Off, Write, Yolo};
        assert_eq!(within_policy(Off, Some(Write)), Write);
        assert_eq!(within_policy(Write, Some(All)), All);
        assert_eq!(within_policy(Write, Some(Yolo)), Write);
        assert_eq!(within_policy(Off, None), Off);
    }

    #[test]
    fn approval_override_applies_only_to_the_owning_connections_turn() {
        let session = "override-owned-turn";
        let (tx, _rx) = mpsc::unbounded_channel();
        let acp_token = acp_session::install(session, "conn-acp", tx);
        let mut installation = None;
        let ack = handle_request(
            9,
            Some("write".to_string()),
            session,
            "conn-acp",
            true,
            &mut installation,
        );
        assert!(matches!(ack, ServerEvent::Ack { id: 9 }), "{ack:?}");
        assert_eq!(get(session), None, "no turn is running yet");

        let desktop_turn = acp_session::claim_turn(session, Some("conn-desktop"));
        assert_eq!(get(session), None, "a desktop turn keeps the configured mode");
        drop(desktop_turn);

        let daemon_turn = acp_session::claim_turn(session, None);
        assert_eq!(get(session), None, "a daemon turn keeps the configured mode");
        drop(daemon_turn);

        let acp_turn = acp_session::claim_turn(session, Some("conn-acp"));
        assert_eq!(get(session), Some(ApprovalMode::Write));

        let cleared = handle_request(10, None, session, "conn-acp", true, &mut installation);
        assert!(matches!(cleared, ServerEvent::Ack { id: 10 }));
        assert!(installation.is_none());
        assert_eq!(get(session), None, "None clears the override");

        drop(acp_turn);
        acp_session::clear(session, acp_token);
    }

    #[tokio::test]
    async fn detached_task_streams_transcript_to_acp_after_parent_turn_ends() {
        use crate::agent::Agent;
        use crate::message::{Message, StreamEvent, ToolDefinition};
        use crate::protocol::NotificationType;
        use crate::provider::{EventStream, Provider};
        use crate::tool::{Registry, ToolContext, ToolExecutionMode};
        use async_trait::async_trait;
        use futures::stream;
        use serde_json::json;
        use std::sync::Arc;
        use std::time::Duration;
        use tokio::sync::watch;

        struct EnvGuard {
            _home: tempfile::TempDir,
            previous: Option<std::ffi::OsString>,
            _lock: std::sync::MutexGuard<'static, ()>,
        }
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                match self.previous.take() {
                    Some(v) => crate::env::set_var("HORON_HOME", v),
                    None => crate::env::remove_var("HORON_HOME"),
                }
                crate::config::Config::invalidate_cache();
            }
        }
        let home = tempfile::tempdir().expect("temp home");
        let previous = std::env::var_os("HORON_HOME");
        let lock = crate::storage::lock_test_env();
        crate::env::set_var("HORON_HOME", home.path());
        crate::config::Config::invalidate_cache();
        let _env = EnvGuard {
            _home: home,
            previous,
            _lock: lock,
        };

        struct GatedStreamProvider {
            gate: watch::Receiver<bool>,
        }
        #[async_trait]
        impl Provider for GatedStreamProvider {
            async fn complete(
                &self,
                _messages: &[Message],
                _tools: &[ToolDefinition],
                _system: &str,
                _resume_session_id: Option<&str>,
            ) -> anyhow::Result<EventStream> {
                let mut rx = self.gate.clone();
                let _ = rx.wait_for(|&released| released).await;
                let events = vec![
                    Ok(StreamEvent::TextDelta("서브에이전트 첫줄\n".to_string())),
                    Ok(StreamEvent::TextDelta("최종 요약".to_string())),
                    Ok(StreamEvent::MessageEnd {
                        stop_reason: Some("end_turn".to_string()),
                    }),
                ];
                Ok(Box::pin(stream::iter(events)))
            }
            fn name(&self) -> &str {
                "gated-task"
            }
            fn fork(&self) -> Arc<dyn Provider> {
                Arc::new(Self {
                    gate: self.gate.clone(),
                })
            }
        }

        let (release_tx, release_rx) = watch::channel(false);
        let provider: Arc<dyn Provider> = Arc::new(GatedStreamProvider { gate: release_rx });
        let registry = Registry::new(Arc::clone(&provider)).await;
        let mut parent = Agent::new_with_initial_working_dir(Arc::clone(&provider), registry.clone(), None);
        parent.set_persistent_runtime(true);
        let parent_id = parent.session_id().to_string();

        let (tx, mut rx) = mpsc::unbounded_channel();
        let acp_token = acp_session::install_with_version(&parent_id, "conn-tern", tx, None, acp_session::Detail::Text);
        let parent_turn = acp_session::claim_turn(&parent_id, Some("conn-tern"));

        let out = registry
            .execute(
                "task",
                json!({
                    "blocking": false,
                    "tasks": [{"name": "scout", "task": "한글 스트리밍"}]
                }),
                ToolContext {
                    session_id: parent_id.clone(),
                    message_id: "msg-detached-task".into(),
                    tool_call_id: "call-detached-task".into(),
                    working_dir: None,
                    stdin_request_tx: None,
                    graceful_shutdown_signal: None,
                    execution_mode: ToolExecutionMode::Direct,
                },
            )
            .await
            .expect("detached task launch");
        let meta = out.metadata.expect("task metadata");
        assert_eq!(meta["tasks"][0]["status"], "started", "{meta}");

        // End the parent turn BEFORE releasing the child stream (real Tern detached race).
        drop(parent_turn);
        let _ = release_tx.send(true);

        let event = tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(ev) = rx.recv().await {
                if matches!(
                    &ev,
                    ServerEvent::Notification {
                        from_session,
                        notification_type: NotificationType::Message { scope: Some(scope), .. },
                        ..
                    } if from_session == "background_task" && scope == "task_transcript"
                ) {
                    return Some(ev);
                }
            }
            None
        })
        .await
        .expect("timed out waiting for task_transcript")
        .expect("expected live task_transcript notification after parent turn ended");

        match event {
            ServerEvent::Notification { message, .. } => {
                assert!(message.contains("서브에이전트 첫줄"), "{message:?}");
            }
            other => panic!("unexpected event: {other:?}"),
        }

        acp_session::clear(&parent_id, acp_token);
    }
}
