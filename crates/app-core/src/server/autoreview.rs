//! Automatic code review spawned when a top-level turn finishes after editing files.
//!
//! Controlled by `/autoreview on|off` (session override) and `[autoreview] enabled`
//! (global default). Spawns a read-only-instructed reviewer child using the same
//! prompt and report-back path as `/review`, with per-parent deduplication so
//! concurrent reviews do not pile up and reviewer children never trigger recursion.

use super::comm_session::spawn_swarm_agent;
use super::comm_worktree::{IsoApply, Isolation};
use super::headless::SpawnExtras;
use super::{SessionInterruptQueues, SwarmEvent, SwarmMember, VersionedPlan, fanout_session_event};
use crate::agent::Agent;
use crate::bus::{Bus, BusEvent, SwarmAwaitCompleted};
use crate::message::{ContentBlock, Role};
use crate::protocol::{NotificationType, ServerEvent};
use crate::provider::Provider;
use crate::session::StoredMessage;
use crate::tool::Registry;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use tokio::sync::{Mutex, RwLock, broadcast};

type SessionAgents = Arc<RwLock<HashMap<String, Arc<Mutex<Agent>>>>>;

/// Snapshot captured while the agent lock is still held at the end of a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AutoreviewRequest {
    pub(super) parent_session_id: String,
    pub(super) working_dir: Option<String>,
    pub(super) model: Option<String>,
}

/// Owned server handles needed to spawn the reviewer child in a detached task.
pub(super) struct AutoreviewRuntime {
    pub(super) sessions: SessionAgents,
    pub(super) global_session_id: Arc<RwLock<String>>,
    pub(super) provider_template: Arc<dyn Provider>,
    pub(super) swarm_members: Arc<RwLock<HashMap<String, SwarmMember>>>,
    pub(super) swarms_by_id: Arc<RwLock<HashMap<String, HashSet<String>>>>,
    pub(super) swarm_coordinators: Arc<RwLock<HashMap<String, String>>>,
    pub(super) swarm_plans: Arc<RwLock<HashMap<String, VersionedPlan>>>,
    pub(super) event_history: Arc<RwLock<VecDeque<SwarmEvent>>>,
    pub(super) event_counter: Arc<AtomicU64>,
    pub(super) swarm_event_tx: broadcast::Sender<SwarmEvent>,
    pub(super) mcp_pool: Arc<crate::mcp::SharedMcpPool>,
    pub(super) soft_interrupt_queues: SessionInterruptQueues,
}

fn active_reviews() -> &'static StdMutex<HashSet<String>> {
    static ACTIVE: OnceLock<StdMutex<HashSet<String>>> = OnceLock::new();
    ACTIVE.get_or_init(|| StdMutex::new(HashSet::new()))
}

struct ActiveReviewGuard {
    parent_session_id: String,
}

impl ActiveReviewGuard {
    fn try_claim(parent_session_id: &str) -> Option<Self> {
        let mut active = active_reviews().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if active.insert(parent_session_id.to_string()) {
            Some(Self {
                parent_session_id: parent_session_id.to_string(),
            })
        } else {
            None
        }
    }
}

impl Drop for ActiveReviewGuard {
    fn drop(&mut self) {
        let mut active = active_reviews().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        active.remove(&self.parent_session_id);
    }
}

fn is_mutating_file_tool_name(name: &str) -> bool {
    matches!(
        name,
        "write" | "edit" | "apply_patch" | "replace" | "hashline_edit" | "patch" | "ast_edit" | "multiedit"
    )
}

fn tool_call_mutates_files(name: &str, input: &serde_json::Value) -> bool {
    if is_mutating_file_tool_name(name) {
        return true;
    }
    if name == "batch" {
        return input
            .get("tool_calls")
            .and_then(|calls| calls.as_array())
            .is_some_and(|calls| {
                calls.iter().any(|call| {
                    call.get("tool")
                        .or_else(|| call.get("name"))
                        .and_then(|tool| tool.as_str())
                        .is_some_and(is_mutating_file_tool_name)
                })
            });
    }
    if name == "toolbox" {
        return input
            .get("tool")
            .or_else(|| input.get("name"))
            .and_then(|tool| tool.as_str())
            .is_some_and(is_mutating_file_tool_name);
    }
    false
}

/// Whether the messages added at or after `start_index` contain at least one
/// file-mutating tool call that completed without error.
pub(super) fn turn_mutated_files(messages: &[StoredMessage], start_index: usize) -> bool {
    let Some(slice) = messages.get(start_index..) else {
        return false;
    };
    let mut mutating_call_ids: HashSet<&str> = HashSet::new();
    for message in slice {
        if message.role == Role::Assistant {
            for block in &message.content {
                if let ContentBlock::ToolUse { id, name, input, .. } = block
                    && tool_call_mutates_files(name, input)
                {
                    mutating_call_ids.insert(id.as_str());
                }
            }
        }
    }
    if mutating_call_ids.is_empty() {
        return false;
    }
    for message in slice {
        if message.role == Role::User {
            for block in &message.content {
                if let ContentBlock::ToolResult {
                    tool_use_id, is_error, ..
                } = block
                    && mutating_call_ids.contains(tool_use_id.as_str())
                    && *is_error != Some(true)
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Decide whether an automatic review should start after a completed turn.
///
/// Never triggers for child sessions (`parent_id.is_some()`), debug/ambient
/// sessions (`is_debug`), cancelled turns, or turns that did not successfully
/// edit files.
pub(super) fn detect_after_turn(agent: &Agent, start_message_index: usize) -> Option<AutoreviewRequest> {
    let config = crate::config::Config::load();
    let enabled = agent.autoreview_enabled().unwrap_or(config.autoreview.enabled);
    if !enabled || agent.graceful_shutdown_signal().is_set() {
        return None;
    }
    let session = agent.session_for_split();
    if session.parent_id.is_some() || session.is_debug {
        return None;
    }
    let history = match session.history_messages() {
        Ok(history) => history,
        Err(error) => {
            crate::logging::warn(&format!(
                "Autoreview: cannot inspect turn history for session {}: {error}",
                session.id
            ));
            return None;
        }
    };
    if !turn_mutated_files(&history, start_message_index) {
        return None;
    }
    let model = session.effective_agent_model("review", config.autoreview.model.clone());
    Some(AutoreviewRequest {
        parent_session_id: session.id.clone(),
        working_dir: session.working_dir.clone(),
        model,
    })
}

async fn run_standalone_review(request: AutoreviewRequest, runtime: AutoreviewRuntime, prompt: String) {
    let working_dir = request.working_dir.as_deref();
    let provider = runtime.provider_template.fork();
    let registry = Registry::new_with_working_dir(provider.clone(), working_dir.map(std::path::Path::new)).await;
    let mut agent = Agent::new_with_parent_and_initial_working_dir(
        provider,
        registry,
        working_dir,
        Some(request.parent_session_id.clone()),
        None,
    );
    agent.set_debug(true);
    if let Some(model) = request
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty() && !model.eq_ignore_ascii_case("inherit"))
        && let Err(error) = agent.set_model(model)
    {
        crate::logging::warn(&format!(
            "Autoreview: standalone reviewer could not select model '{model}' for session {}: {error:#}",
            request.parent_session_id
        ));
    }
    let child_id = agent.session_id().to_string();
    let name = agent
        .session_short_name()
        .map(str::to_string)
        .unwrap_or_else(|| child_id[..8.min(child_id.len())].to_string());
    let delivered = fanout_session_event(
        &runtime.swarm_members,
        &request.parent_session_id,
        ServerEvent::Notification {
            from_session: child_id.clone(),
            from_name: Some("autoreview".to_string()),
            notification_type: NotificationType::Message {
                scope: Some("autoreview".to_string()),
                tldr: Some("Automatic review started".to_string()),
            },
            message: format!("Automatic review started ({child_id}). Its report comes here when it is done."),
        },
    )
    .await;
    if delivered == 0 {
        crate::logging::debug(&format!(
            "Autoreview: no attached client received start notice for session {}",
            request.parent_session_id
        ));
    }
    let (completed, outcome, report) = match agent.run_once_capture(&prompt).await {
        Ok(text) if !text.trim().is_empty() => (true, "finished", text),
        Ok(_) => (true, "finished", "It gave no report.".to_string()),
        Err(error) => (false, "failed", format!("Automatic review failed: {error:#}")),
    };
    agent.mark_closed();
    let summary = format!("Review by {name} ({child_id}) {outcome}");
    Bus::global().publish(BusEvent::SwarmAwaitCompleted(SwarmAwaitCompleted {
        session_id: request.parent_session_id,
        completed,
        notification: format!("{summary}\n\n{report}"),
        summary,
        notify: true,
        wake: false,
    }));
}

/// Start an automatic review asynchronously if none is already running for this
/// parent session. Reports the finished review back into the parent session
/// without starting a recursive turn (`wake: false`).
pub(super) fn maybe_spawn(request: AutoreviewRequest, runtime: AutoreviewRuntime) {
    let Some(guard) = ActiveReviewGuard::try_claim(&request.parent_session_id) else {
        crate::logging::debug(&format!(
            "Autoreview: skipping duplicate review for session {} while one is already running",
            request.parent_session_id
        ));
        return;
    };

    tokio::spawn(async move {
        let _guard = guard;
        let prompt = super::runtime_commands::review_prompt("");
        if !crate::config::config().features.swarm {
            run_standalone_review(request, runtime, prompt).await;
            return;
        }
        // Subscribe before spawning so a fast reviewer cannot finish before we listen.
        let events = Bus::global().subscribe();
        let swarm_id = {
            let members = runtime.swarm_members.read().await;
            members
                .get(&request.parent_session_id)
                .and_then(|member| member.swarm_id.clone())
        }
        .or_else(|| super::swarm_id_for_session(&request.parent_session_id))
        .unwrap_or_else(|| format!("autoreview-{}", request.parent_session_id));

        match spawn_swarm_agent(
            &request.parent_session_id,
            &swarm_id,
            request.working_dir,
            Some(prompt),
            None,
            request.model,
            None,
            Some("autoreview".to_string()),
            Isolation::None,
            IsoApply::default(),
            SpawnExtras::default(),
            &runtime.sessions,
            &runtime.global_session_id,
            &runtime.provider_template,
            &runtime.swarm_members,
            &runtime.swarms_by_id,
            &runtime.swarm_coordinators,
            &runtime.swarm_plans,
            &runtime.event_history,
            &runtime.event_counter,
            &runtime.swarm_event_tx,
            &runtime.mcp_pool,
            &runtime.soft_interrupt_queues,
        )
        .await
        {
            Ok(child_id) => {
                crate::logging::info(&format!(
                    "Autoreview: started reviewer {} for session {}",
                    child_id, request.parent_session_id
                ));
                let delivered = fanout_session_event(
                    &runtime.swarm_members,
                    &request.parent_session_id,
                    ServerEvent::Notification {
                        from_session: child_id.clone(),
                        from_name: Some("autoreview".to_string()),
                        notification_type: NotificationType::Message {
                            scope: Some("autoreview".to_string()),
                            tldr: Some("Automatic review started".to_string()),
                        },
                        message: format!(
                            "Automatic review started ({child_id}). Its report comes here when it is done."
                        ),
                    },
                )
                .await;
                if delivered == 0 {
                    crate::logging::debug(&format!(
                        "Autoreview: no attached client received start notice for session {}",
                        request.parent_session_id
                    ));
                }
                super::child_reports::report_back(events, request.parent_session_id.clone(), child_id, "Review").await;
            }
            Err(error) => {
                crate::logging::warn(&format!(
                    "Autoreview: failed to start automatic review for session {}: {error:#}",
                    request.parent_session_id
                ));
            }
        }
    });
}

#[cfg(test)]
#[path = "autoreview_tests.rs"]
mod autoreview_tests;
