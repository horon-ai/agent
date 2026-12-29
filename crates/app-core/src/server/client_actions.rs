#![cfg_attr(test, allow(clippy::items_after_test_module))]

use super::client_disconnect_cleanup::blocking_session_io;
use super::{
    ClientConnectionInfo, SessionInterruptQueues, SwarmEvent, SwarmMember, SwarmState, VersionedPlan,
    broadcast_swarm_status, fanout_session_event, persist_swarm_state_for, queue_soft_interrupt_for_session,
    remove_session_from_swarm, swarm_id_for_session,
};
use crate::agent::Agent;
use crate::ambient::runner::SESSION_BUSY;
use crate::protocol::{FeatureToggle, NotificationType, Request, ServerEvent};
use crate::session::Session;
use horon_agent_agent_runtime::SoftInterruptSource;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{Mutex, RwLock, broadcast, mpsc};

type SessionAgents = Arc<RwLock<HashMap<String, Arc<Mutex<Agent>>>>>;

pub(super) struct NotifySessionContext<'a> {
    pub sessions: &'a SessionAgents,
    pub soft_interrupt_queues: &'a SessionInterruptQueues,
    pub client_connections: &'a Arc<RwLock<HashMap<String, ClientConnectionInfo>>>,
    pub swarm_members: &'a Arc<RwLock<HashMap<String, SwarmMember>>>,
    pub swarms_by_id: &'a Arc<RwLock<HashMap<String, HashSet<String>>>>,
    pub event_history: &'a Arc<RwLock<std::collections::VecDeque<SwarmEvent>>>,
    pub event_counter: &'a Arc<std::sync::atomic::AtomicU64>,
    pub swarm_event_tx: &'a broadcast::Sender<SwarmEvent>,
    pub client_event_tx: &'a mpsc::UnboundedSender<ServerEvent>,
}

/// Serve one [`Request::NotifySession`]; any other request is not for it.
pub(super) async fn handle_notify_session(request: Request, ctx: NotifySessionContext<'_>) {
    let Request::NotifySession {
        id,
        session_id,
        message,
        only_if_idle,
    } = request
    else {
        return;
    };
    let target_has_client = {
        let connections = ctx.client_connections.read().await;
        connections
            .values()
            .any(|connection| connection.session_id == session_id)
    };

    // Without a client nothing here would run a queued message: it would wait
    // for whoever opens the session next. The refusal sends the caller back to
    // resume the session itself, at once when it is not live and otherwise
    // when it has left its reconnect grace.
    let may_queue = target_has_client && !only_if_idle;
    let notice = ServerEvent::Notification {
        from_session: "schedule".to_string(),
        from_name: Some("scheduled task".to_string()),
        notification_type: NotificationType::Message {
            scope: Some("scheduled".to_string()),
            tldr: Some(crate::ambient::scheduled_notice(&message)),
        },
        message: message.clone(),
    };
    let ran_immediately = if target_has_client || only_if_idle {
        super::live_turn::run_live_system_turn_if_idle(
            &session_id,
            &message,
            notice.clone(),
            ctx.sessions,
            super::live_turn::LiveTurnSwarmContext::new(
                ctx.swarm_members,
                ctx.swarms_by_id,
                ctx.event_history,
                ctx.event_counter,
                ctx.swarm_event_tx,
            ),
        )
        .await
    } else {
        false
    };

    let refused = !may_queue && !ran_immediately;
    let notified = if ran_immediately || refused {
        false
    } else {
        let members = ctx.swarm_members.read().await;
        if members.contains_key(&session_id) {
            drop(members);
            fanout_session_event(ctx.swarm_members, &session_id, notice).await > 0
        } else {
            false
        }
    };

    let queued_interrupt = if ran_immediately || refused {
        false
    } else {
        queue_soft_interrupt_for_session(
            &session_id,
            message.clone(),
            false,
            SoftInterruptSource::System,
            ctx.soft_interrupt_queues,
            ctx.sessions,
        )
        .await
    };

    if ran_immediately || notified || queued_interrupt {
        let _ = ctx.client_event_tx.send(ServerEvent::Done { id });
    } else {
        let live = refused && ctx.sessions.read().await.contains_key(&session_id);
        let state = if live { SESSION_BUSY } else { "is not currently live" };
        let _ = ctx.client_event_tx.send(ServerEvent::Error {
            id,
            message: format!("Session '{session_id}' {state}"),
            retry_after_secs: None,
        });
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "set feature mutates agent state, persistence, swarm/session metadata, and client notifications together"
)]
pub(super) async fn handle_set_feature(
    id: u64,
    feature: FeatureToggle,
    enabled: bool,
    agent: &Arc<Mutex<Agent>>,
    client_session_id: &str,
    _friendly_name: &Option<String>,
    swarm_enabled: &mut bool,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    swarm_coordinators: &Arc<RwLock<HashMap<String, String>>>,
    swarm_plans: &Arc<RwLock<HashMap<String, VersionedPlan>>>,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) {
    match feature {
        FeatureToggle::Memory => {
            let mut agent_guard = agent.lock().await;
            if enabled {
                // An explicit enable restores the last backend or selects the
                // policy fallback, so the toggle cannot leave the session at
                // `enabled = true` with an `off` backend.
                agent_guard.enable_memory().await;
            } else {
                agent_guard.set_memory_enabled(false);
                // Disabling memory resolves the session to `off`, so the tool
                // surface follows the toggle instead of keeping the wiki tool.
                agent_guard.sync_memory_backend_tools().await;
            }
            drop(agent_guard);
            if !enabled {
                crate::memory::clear_pending_memory(client_session_id);
            }
            crate::runtime_memory_log::emit_event(
                crate::runtime_memory_log::RuntimeMemoryLogEvent::new(
                    "memory_feature_toggled",
                    if enabled {
                        "memory_feature_enabled"
                    } else {
                        "memory_feature_disabled"
                    },
                )
                .with_session_id(client_session_id.to_string())
                .force_attribution(),
            );
            let _ = client_event_tx.send(ServerEvent::Done { id });
        }
        FeatureToggle::Autoreview => {
            let mut agent_guard = agent.lock().await;
            match agent_guard.set_autoreview_enabled(enabled) {
                Ok(()) => {
                    let _ = client_event_tx.send(ServerEvent::Done { id });
                }
                Err(error) => {
                    let _ = client_event_tx.send(ServerEvent::Error {
                        id,
                        message: crate::util::format_error_chain(&error),
                        retry_after_secs: None,
                    });
                }
            }
        }
        FeatureToggle::Autojudge => {
            let mut agent_guard = agent.lock().await;
            match agent_guard.set_autojudge_enabled(enabled) {
                Ok(()) => {
                    let _ = client_event_tx.send(ServerEvent::Done { id });
                }
                Err(error) => {
                    let _ = client_event_tx.send(ServerEvent::Error {
                        id,
                        message: crate::util::format_error_chain(&error),
                        retry_after_secs: None,
                    });
                }
            }
        }
        FeatureToggle::Swarm => {
            if *swarm_enabled == enabled {
                let _ = client_event_tx.send(ServerEvent::Done { id });
                return;
            }
            *swarm_enabled = enabled;

            let (old_swarm_id, working_dir) = {
                let mut members = swarm_members.write().await;
                if let Some(member) = members.get_mut(client_session_id) {
                    let old = member.swarm_id.clone();
                    let wd = member.working_dir.clone();
                    member.swarm_enabled = enabled;
                    if !enabled {
                        member.swarm_id = None;
                        member.role = "agent".to_string();
                    }
                    (old, wd)
                } else {
                    (None, None)
                }
            };

            if let Some(ref old_id) = old_swarm_id {
                remove_session_from_swarm(
                    client_session_id,
                    old_id,
                    swarm_members,
                    swarms_by_id,
                    swarm_coordinators,
                    swarm_plans,
                )
                .await;
            }

            if enabled {
                let _ = working_dir;
                let new_swarm_id = swarm_id_for_session(client_session_id);
                if let Some(ref id) = new_swarm_id {
                    {
                        let mut swarms = swarms_by_id.write().await;
                        swarms
                            .entry(id.clone())
                            .or_insert_with(HashSet::new)
                            .insert(client_session_id.to_string());
                    }

                    {
                        let mut members = swarm_members.write().await;
                        if let Some(member) = members.get_mut(client_session_id) {
                            member.swarm_id = Some(id.clone());
                            member.role = "agent".to_string();
                        }
                    }

                    broadcast_swarm_status(id, swarm_members, swarms_by_id).await;
                    let swarm_state = SwarmState {
                        members: Arc::clone(swarm_members),
                        swarms_by_id: Arc::clone(swarms_by_id),
                        plans: Arc::clone(swarm_plans),
                        coordinators: Arc::clone(swarm_coordinators),
                    };
                    persist_swarm_state_for(id, &swarm_state).await;
                } else {
                    let _ = client_event_tx.send(ServerEvent::SwarmStatus { members: Vec::new() });
                }
            } else {
                let _ = client_event_tx.send(ServerEvent::SwarmStatus { members: Vec::new() });
            }

            let _ = client_event_tx.send(ServerEvent::Done { id });
        }
    }
}

/// Bookmark or unbookmark the session. A save label is the name the user chose,
/// so it doubles as the session title and is announced like a rename.
pub(super) async fn handle_set_session_saved(
    id: u64,
    saved: bool,
    label: Option<String>,
    agent: &Arc<Mutex<Agent>>,
    client_session_id: &str,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) {
    let result = agent.lock().await.set_session_saved(saved, label.clone());
    if let Err(error) = result {
        let _ = client_event_tx.send(ServerEvent::Error {
            id,
            message: crate::util::format_error_chain(&error),
            retry_after_secs: None,
        });
        return;
    }
    crate::session_list_cache::invalidate();
    let label = label.as_deref().map(str::trim).filter(|label| !label.is_empty());
    if saved && label.is_some() {
        let (session_id, display_title) = {
            let agent = agent.lock().await;
            (agent.session_id().to_string(), agent.session_display_title_or_name())
        };
        broadcast_session_renamed(
            swarm_members,
            client_session_id,
            client_event_tx,
            ServerEvent::SessionRenamed {
                session_id,
                title: label.map(ToOwned::to_owned),
                display_title,
            },
        )
        .await;
    }
    let _ = client_event_tx.send(ServerEvent::Done { id });
}

/// Apply one revision-checked todo status change and publish it.
///
/// The write goes through the shared todo lock and the same store as the todo
/// tool, so the two cannot both validate one list and then overwrite each
/// other. Publishing `TodoUpdated` is what turns a local edit into the
/// `TodoChanged` every attached client already listens for; without it another
/// client would keep showing the list it had before this edit.
///
/// A refusal is not an error: the stored list stands, and the reply carries the
/// refusal and the revision it stands at so the caller refreshes. Nothing here
/// starts a turn or sends a prompt, and no Agent lock is taken: the todo lock
/// alone orders the edit with a tool write, so an edit during a turn is safe.
pub(super) fn handle_set_todo_status(
    id: u64,
    expected_revision: String,
    todo_id: String,
    status: String,
    client_session_id: &str,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) {
    let outcome = match crate::todo::apply_todo_status_edit(client_session_id, &expected_revision, &todo_id, &status) {
        Ok(outcome) => outcome,
        Err(error) => {
            drop(client_event_tx.send(ServerEvent::Error {
                id,
                message: crate::util::format_error_chain(&error),
                retry_after_secs: None,
            }));
            return;
        }
    };
    if outcome.applied {
        crate::bus::Bus::global().publish(crate::bus::BusEvent::TodoUpdated(crate::bus::TodoEvent {
            session_id: client_session_id.to_string(),
            todos: outcome.todos.clone(),
        }));
    }
    let event = crate::protocol::TodoEditResultEvent {
        id,
        applied: outcome.applied,
        refusal: outcome.refusal.map(|refusal| refusal.as_str().to_string()),
        revision: outcome.revision,
    };
    drop(client_event_tx.send(ServerEvent::TodoEditResult(event)));
}

async fn broadcast_session_renamed(
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    client_session_id: &str,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
    event: ServerEvent,
) -> usize {
    let ServerEvent::SessionRenamed { session_id, .. } = &event else {
        return 0;
    };
    let renamed_session_id = session_id.clone();
    let mut delivered = fanout_session_event(swarm_members, &renamed_session_id, event.clone()).await;
    if renamed_session_id != client_session_id {
        delivered += fanout_session_event(swarm_members, client_session_id, event.clone()).await;
    }
    if delivered == 0 {
        let _ = client_event_tx.send(event);
    }
    delivered
}

pub(super) async fn handle_archive_session(
    id: u64,
    archived: bool,
    reason: Option<String>,
    agent: &Arc<Mutex<Agent>>,
    client_session_id: &str,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) {
    let started = Instant::now();
    let reason = reason.unwrap_or_else(|| {
        if archived {
            "api archive".to_string()
        } else {
            "api restore".to_string()
        }
    });
    if let Err(error) = settle_owed_resume_commit(agent, client_session_id).await {
        send_owed_commit_error(id, &error, client_event_tx);
        return;
    }
    let result = agent.lock().await.record_archive(archived, &reason);
    match result {
        Ok(changed) => {
            crate::session_list_cache::invalidate();
            crate::logging::event_info(
                "SESSION_LIFECYCLE",
                vec![
                    ("phase", "archive_done".to_string()),
                    ("request_id", id.to_string()),
                    ("session_id", client_session_id.to_string()),
                    ("archived", archived.to_string()),
                    ("changed", changed.to_string()),
                    ("elapsed_ms", started.elapsed().as_millis().to_string()),
                ],
            );
            let _ = client_event_tx.send(ServerEvent::Done { id });
        }
        Err(error) => {
            crate::logging::event_warn(
                "SESSION_LIFECYCLE",
                vec![
                    ("phase", "archive_error".to_string()),
                    ("request_id", id.to_string()),
                    ("session_id", client_session_id.to_string()),
                    ("archived", archived.to_string()),
                    ("error", crate::util::format_error_chain(&error)),
                    ("elapsed_ms", started.elapsed().as_millis().to_string()),
                ],
            );
            let _ = client_event_tx.send(ServerEvent::Error {
                id,
                message: crate::util::format_error_chain(&error),
                retry_after_secs: None,
            });
        }
    }
}

pub(super) enum TitleChange {
    Manual(Option<String>),
    Initial(String),
}

pub(super) async fn handle_rename_session(
    id: u64,
    change: TitleChange,
    agent: &Arc<Mutex<Agent>>,
    client_session_id: &str,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) {
    let started = Instant::now();
    let (title, initial) = match change {
        TitleChange::Manual(title) => (title, false),
        TitleChange::Initial(title) => (Some(title), true),
    };
    let normalized_title = title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(ToOwned::to_owned);
    crate::logging::event_info(
        "SESSION_LIFECYCLE",
        vec![
            ("phase", "rename_start".to_string()),
            ("request_id", id.to_string()),
            ("session_id", client_session_id.to_string()),
            (
                "title_chars",
                normalized_title
                    .as_ref()
                    .map(|title| title.chars().count().to_string())
                    .unwrap_or_else(|| "0".to_string()),
            ),
        ],
    );

    let (renamed_session_id, display_title) = {
        let mut agent_guard = agent.lock().await;
        // A manual rename or bookmark can arrive while the suggestion is generated.
        // Keep the decision and the write in the same critical section.
        if initial
            && (normalized_title.is_none()
                || agent_guard.session_id() != client_session_id
                || !agent_guard.accepts_initial_title())
        {
            drop(client_event_tx.send(ServerEvent::Done { id }));
            return;
        }
        match agent_guard.rename_session_title(normalized_title.clone()) {
            Ok(display_title) => (agent_guard.session_id().to_string(), display_title),
            Err(error) => {
                crate::logging::event_warn(
                    "SESSION_LIFECYCLE",
                    vec![
                        ("phase", "rename_error".to_string()),
                        ("request_id", id.to_string()),
                        ("session_id", client_session_id.to_string()),
                        ("error", crate::util::format_error_chain(&error)),
                        ("elapsed_ms", started.elapsed().as_millis().to_string()),
                    ],
                );
                let _ = client_event_tx.send(ServerEvent::Error {
                    id,
                    message: crate::util::format_error_chain(&error),
                    retry_after_secs: None,
                });
                return;
            }
        }
    };

    crate::session_list_cache::invalidate();
    let event = ServerEvent::SessionRenamed {
        session_id: renamed_session_id.clone(),
        title: normalized_title,
        display_title,
    };
    let delivered = broadcast_session_renamed(swarm_members, client_session_id, client_event_tx, event).await;
    let _ = client_event_tx.send(ServerEvent::Done { id });
    crate::logging::event_info(
        "SESSION_LIFECYCLE",
        vec![
            ("phase", "rename_done".to_string()),
            ("request_id", id.to_string()),
            ("session_id", renamed_session_id),
            ("client_session_id", client_session_id.to_string()),
            ("delivered", delivered.to_string()),
            ("elapsed_ms", started.elapsed().as_millis().to_string()),
        ],
    );
}

/// Land a resume commit the session still owes before a handler reads or
/// writes it on disk outside the agent's own save path.
///
/// Nothing owed is the common case and takes no lock, so busy sessions keep
/// their lock-free paths. While a commit is owed no turn can run (every entry
/// commits first), so the lock wait is short.
async fn settle_owed_resume_commit(agent: &Arc<Mutex<Agent>>, session_id: &str) -> anyhow::Result<()> {
    if !crate::agent::resume_commit_owed(session_id) {
        return Ok(());
    }
    let mut agent_guard = agent.lock().await;
    blocking_session_io(|| agent_guard.finish_resume_persistence())
}

fn send_owed_commit_error(id: u64, error: &anyhow::Error, client_event_tx: &mpsc::UnboundedSender<ServerEvent>) {
    let _ = client_event_tx.send(ServerEvent::Error {
        id,
        message: crate::util::format_error_chain(error),
        retry_after_secs: Some(1),
    });
}

fn load_split_parent(parent_session_id: &str, live_parent: Option<&Session>) -> anyhow::Result<Session> {
    // Keep the persisted snapshot authoritative, including while the parent is
    // busy. A brand-new Agent may not have saved anything yet, however. Only a
    // missing snapshot permits an in-memory fallback, never corrupt/unreadable
    // history or a session belonging to a different client.
    Session::load(parent_session_id).or_else(|error| {
        let missing = error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound);
        match live_parent.filter(|parent| missing && parent.id == parent_session_id) {
            Some(parent) => Ok(parent.clone()),
            None => Err(error),
        }
    })
}

fn clone_split_session(
    parent_session_id: &str,
    live_parent: Option<&Session>,
    consult: bool,
    boundary: Option<&str>,
) -> anyhow::Result<(String, String)> {
    let parent = load_split_parent(parent_session_id, live_parent)?;

    let mut child = Session::create(Some(parent_session_id.to_string()), None);
    // A summary covers a window the boundary may have cut, so a boundary fork
    // starts uncompacted; the full fork keeps the parent's compaction.
    if let Some(boundary) = boundary {
        let boundary = boundary.trim();
        anyhow::ensure!(
            !boundary.is_empty(),
            "Invalid request: fork requires a recorded boundary"
        );
        child.inherit_history_before(&parent, boundary)?;
        child.compaction = None;
    } else {
        child.inherit_history(&parent)?;
        child.compaction = parent.compaction.clone();
    }
    child.inherit_cache_root(&parent);
    child.mark_branch();
    child.system_prompt = parent.system_prompt.clone();
    child.working_dir = parent.working_dir.clone();
    child.model = parent.model.clone();
    child.provider_key = parent.provider_key.clone();
    child.route_api_method = parent.route_api_method.clone();
    child.status = crate::session::SessionStatus::Closed;
    // A read-only consult child is persisted with the flag, so it is already
    // narrow when its id is answered and stays narrow after a daemon restart.
    // A normal parent does not become consult, but a consult parent can never
    // be copied into a wider child: the classification only ever narrows.
    child.consult = consult || parent.consult;
    child.role_tools = parent.role_tools.clone();
    // The parent agent keeps ownership of any in-flight request; tell the
    // forked agent so it treats the next prompt as fresh work instead of
    // continuing (and duplicating) the parent's current turn.
    child.append_fork_notice(parent_session_id, parent.display_name());
    crate::i18n::inherit_session_language(parent_session_id, &child.id);
    crate::persona_session::inherit_session_persona(parent_session_id, &child.id, crate::persona::RenderMode::Full);
    child.save()?;

    let name = child.display_name().to_string();
    Ok((child.id.clone(), name))
}

/// Clone the parent's messages that came before `boundary_message_id`.
///
/// Unlike a whole-session split, the boundary resolves against the parent's
/// selected head inside [`Session::inherit_history_before`], so a stale id
/// fails before the child is saved and the parent keeps every message. The
/// compaction boundary is deliberately not copied: it covered a window that
/// may reach past the fork, and the child replays its own prefix from the
/// original messages instead.
fn clone_split_session_at(
    parent_session_id: &str,
    boundary_message_id: &str,
    live_parent: Option<&Session>,
) -> anyhow::Result<(String, String)> {
    clone_split_session(parent_session_id, live_parent, false, Some(boundary_message_id))
}

fn transfer_active_messages(session: &Session) -> Vec<crate::message::Message> {
    let start = session
        .compaction_for_active_context()
        .as_ref()
        .map(|state| state.compacted_count.min(session.active_context().len()))
        .unwrap_or(0);
    session.active_context()[start..]
        .iter()
        .map(crate::session::StoredMessage::to_message)
        .collect()
}

fn create_transfer_child_session(
    parent_session_id: &str,
    parent: &Session,
    compaction: Option<crate::session::StoredCompactionState>,
) -> anyhow::Result<(String, String)> {
    let todos = crate::todo::load_todos(parent_session_id).unwrap_or_default();
    let mut child = Session::create(Some(parent_session_id.to_string()), None);
    child.inherit_cache_root(parent);
    child.mark_branch();
    child.replace_messages(Vec::new());
    child.compaction = compaction;
    child.system_prompt = parent.system_prompt.clone();
    child.working_dir = parent.working_dir.clone();
    child.model = parent.model.clone();
    child.provider_key = parent.provider_key.clone();
    child.route_api_method = parent.route_api_method.clone();
    child.subagent_model = parent.subagent_model.clone();
    child.model_preset = parent.model_preset.clone();
    child.improve_mode = parent.improve_mode;
    child.autoreview_enabled = parent.autoreview_enabled;
    child.autojudge_enabled = parent.autojudge_enabled;
    // A handoff of a read-only consult child is still a consult child.
    child.consult = parent.consult;
    child.role_tools = parent.role_tools.clone();
    child.provider_session_id = None;
    child.status = crate::session::SessionStatus::Closed;
    // Copied before the child is saved, so a handoff never loses it.
    crate::spawn_context::copy(parent_session_id, &child.id)?;
    crate::i18n::inherit_session_language(parent_session_id, &child.id);
    crate::persona_session::inherit_session_persona(parent_session_id, &child.id, crate::persona::RenderMode::Full);
    child.save()?;
    crate::todo::save_todos(&child.id, &todos)?;
    Ok((child.id.clone(), child.display_name().to_string()))
}

/// Dispatch the two split requests that share one runner.
///
/// The match in `client_lifecycle` names both variants once and hands the
/// request here, so the lifecycle loop stays a router and the fork-specific
/// argument extraction lives beside the handlers it feeds.
pub(super) async fn dispatch_split(
    request: Request,
    client_session_id: &str,
    agent: &Arc<Mutex<Agent>>,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) {
    match request {
        Request::Split { id, consult, boundary } => {
            handle_split(id, client_session_id, agent, client_event_tx, consult, boundary).await
        }
        Request::SplitAt {
            id,
            boundary_message_id,
        } => {
            handle_split_at(id, &boundary_message_id, client_session_id, agent, client_event_tx).await;
        }
        _ => unreachable!("dispatch_split is reached only for split requests"),
    }
}

pub(super) async fn handle_split(
    id: u64,
    client_session_id: &str,
    agent: &Arc<Mutex<Agent>>,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
    consult: bool,
    boundary: Option<String>,
) {
    run_split_request(
        id,
        client_session_id,
        agent,
        client_event_tx,
        "split",
        "Failed to save split session",
        |live_parent| clone_split_session(client_session_id, live_parent, consult, boundary.as_deref()),
    )
    .await;
}

/// Fork the attached session from a recorded boundary.
///
/// The clone resolves the boundary against the parent's persisted head, so a
/// stale picker is refused here and the response carries no new session: the
/// connection stays on the parent it was already attached to.
pub(super) async fn handle_split_at(
    id: u64,
    boundary_message_id: &str,
    client_session_id: &str,
    agent: &Arc<Mutex<Agent>>,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) {
    run_split_request(
        id,
        client_session_id,
        agent,
        client_event_tx,
        "split_at",
        "Failed to fork the session from the recorded boundary",
        |live_parent| clone_split_session_at(client_session_id, boundary_message_id, live_parent),
    )
    .await;
}

/// The work both split requests share: settle what is owed, clone off the
/// persisted snapshot without awaiting a busy agent, and answer once.
async fn run_split_request(
    id: u64,
    client_session_id: &str,
    agent: &Arc<Mutex<Agent>>,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
    kind: &'static str,
    failure: &'static str,
    clone: impl FnOnce(Option<&Session>) -> anyhow::Result<(String, String)>,
) {
    let started = Instant::now();
    crate::logging::event_info(
        "SESSION_LIFECYCLE",
        vec![
            ("phase", format!("{kind}_start")),
            ("request_id", id.to_string()),
            ("session_id", client_session_id.to_string()),
        ],
    );
    if let Err(error) = settle_owed_resume_commit(agent, client_session_id).await {
        send_owed_commit_error(id, &error, client_event_tx);
        return;
    }
    // Splitting must remain available during a streaming turn. Never await the
    // Agent lock: busy sessions can still fork their last persisted snapshot.
    let result = {
        let idle_agent = agent.try_lock().ok();
        clone(idle_agent.as_ref().map(|agent| agent.session_for_split()))
    };
    let (new_session_id, new_session_name) = match result {
        Ok(result) => result,
        Err(e) => {
            crate::logging::event_warn(
                "SESSION_LIFECYCLE",
                vec![
                    ("phase", format!("{kind}_error")),
                    ("request_id", id.to_string()),
                    ("session_id", client_session_id.to_string()),
                    ("error", crate::util::format_error_chain(&e)),
                    ("elapsed_ms", started.elapsed().as_millis().to_string()),
                ],
            );
            let _ = client_event_tx.send(ServerEvent::Error {
                id,
                // A boundary that is gone is the request's fault, and says so.
                message: match e.to_string() {
                    refused if refused.starts_with("Invalid request: ") => refused,
                    error => format!("{failure}: {error}"),
                },
                retry_after_secs: None,
            });
            return;
        }
    };
    crate::logging::event_info(
        "SESSION_LIFECYCLE",
        vec![
            ("phase", format!("{kind}_done")),
            ("request_id", id.to_string()),
            ("session_id", client_session_id.to_string()),
            ("new_session_id", new_session_id.clone()),
            ("elapsed_ms", started.elapsed().as_millis().to_string()),
        ],
    );

    let _ = client_event_tx.send(ServerEvent::SplitResponse {
        id,
        new_session_id,
        new_session_name,
    });
}

pub(super) async fn handle_transfer(
    id: u64,
    client_session_id: &str,
    agent: &Arc<Mutex<Agent>>,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) {
    let started = Instant::now();
    crate::logging::event_info(
        "SESSION_LIFECYCLE",
        vec![
            ("phase", "transfer_start".to_string()),
            ("request_id", id.to_string()),
            ("session_id", client_session_id.to_string()),
        ],
    );
    // The parent is read from disk, so an owed resume commit must land first or
    // the child would miss the restored state (for example a working dir override).
    if let Err(error) = settle_owed_resume_commit(agent, client_session_id).await {
        send_owed_commit_error(id, &error, client_event_tx);
        return;
    }
    let parent = match Session::load(client_session_id) {
        Ok(session) => session,
        Err(error) => {
            crate::logging::event_warn(
                "SESSION_LIFECYCLE",
                vec![
                    ("phase", "transfer_load_error".to_string()),
                    ("request_id", id.to_string()),
                    ("session_id", client_session_id.to_string()),
                    ("error", crate::util::format_error_chain(&error)),
                    ("elapsed_ms", started.elapsed().as_millis().to_string()),
                ],
            );
            let _ = client_event_tx.send(ServerEvent::Error {
                id,
                message: format!("Failed to load session for transfer: {error}"),
                retry_after_secs: None,
            });
            return;
        }
    };

    let provider = {
        let agent_guard = agent.lock().await;
        agent_guard.provider_fork()
    };

    let transfer_compaction = match crate::compaction::build_transfer_compaction_state(
        provider,
        transfer_active_messages(&parent),
        parent.compaction.clone(),
    )
    .await
    {
        Ok(compaction) => compaction,
        Err(error) => {
            crate::logging::event_warn(
                "SESSION_LIFECYCLE",
                vec![
                    ("phase", "transfer_compaction_error".to_string()),
                    ("request_id", id.to_string()),
                    ("session_id", client_session_id.to_string()),
                    ("error", crate::util::format_error_chain(&error)),
                    ("elapsed_ms", started.elapsed().as_millis().to_string()),
                ],
            );
            let _ = client_event_tx.send(ServerEvent::Error {
                id,
                message: format!("Failed to compact session for transfer: {error}"),
                retry_after_secs: None,
            });
            return;
        }
    };

    let (new_session_id, new_session_name) =
        match create_transfer_child_session(client_session_id, &parent, transfer_compaction) {
            Ok(result) => result,
            Err(error) => {
                crate::logging::event_warn(
                    "SESSION_LIFECYCLE",
                    vec![
                        ("phase", "transfer_create_error".to_string()),
                        ("request_id", id.to_string()),
                        ("session_id", client_session_id.to_string()),
                        ("error", crate::util::format_error_chain(&error)),
                        ("elapsed_ms", started.elapsed().as_millis().to_string()),
                    ],
                );
                let _ = client_event_tx.send(ServerEvent::Error {
                    id,
                    message: format!("Failed to create transfer session: {error}"),
                    retry_after_secs: None,
                });
                return;
            }
        };
    crate::logging::event_info(
        "SESSION_LIFECYCLE",
        vec![
            ("phase", "transfer_done".to_string()),
            ("request_id", id.to_string()),
            ("session_id", client_session_id.to_string()),
            ("new_session_id", new_session_id.clone()),
            ("elapsed_ms", started.elapsed().as_millis().to_string()),
        ],
    );

    let _ = client_event_tx.send(ServerEvent::SplitResponse {
        id,
        new_session_id,
        new_session_name,
    });
}

#[cfg(test)]
#[path = "client_actions_tests.rs"]
mod tests;

/// Decide whether an idle live session still owes the model a continuation.
///
/// This is the live-session analog of `restored_session_was_interrupted`: a
/// session "would continue if resumed" when it has a pending reload-recovery
/// directive, when it carries reload-interruption markers, or when its last
/// model-visible message is a user/tool turn the assistant never answered
/// (e.g. the turn errored or the process was interrupted mid-generation).
fn live_session_owes_continuation(agent: &Agent) -> bool {
    // Never continue an empty/fresh session.
    if agent.visible_conversation_message_count() == 0 {
        return false;
    }

    if super::reload_recovery::peek_for_session(agent.session_id())
        .ok()
        .flatten()
        .map(|record| record.status == super::reload_recovery::ReloadRecoveryStatus::Pending)
        .unwrap_or(false)
    {
        return true;
    }

    if super::client_session::session_was_interrupted_by_reload(agent) {
        return true;
    }

    matches!(agent.last_visible_conversation_role(), Some(crate::message::Role::User))
}

/// Continue every live, idle session that would auto-resume on a reload.
///
/// This is the on-demand equivalent of the post-reload recovery sweep: it walks
/// the currently-live sessions, and for each idle one that still owes the model
/// a continuation, injects the standard "continue where you left off" reminder
/// so the session picks back up without the user having to open each one.
#[expect(
    clippy::too_many_arguments,
    reason = "resuming live sessions needs session, swarm membership, and status event state"
)]
pub(super) async fn handle_resume_all_sessions(
    id: u64,
    sessions: &SessionAgents,
    swarm_members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
    swarms_by_id: &Arc<RwLock<HashMap<String, HashSet<String>>>>,
    event_history: &Arc<RwLock<std::collections::VecDeque<SwarmEvent>>>,
    event_counter: &Arc<std::sync::atomic::AtomicU64>,
    swarm_event_tx: &broadcast::Sender<SwarmEvent>,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) {
    // Snapshot live sessions (those with at least one live client attachment).
    let live_session_ids: Vec<String> = {
        let members = swarm_members.read().await;
        members
            .iter()
            .filter(|(_, member)| !member.event_txs.is_empty() || !member.event_tx.is_closed())
            .map(|(session_id, _)| session_id.clone())
            .collect()
    };

    let mut resumed_sessions: Vec<String> = Vec::new();
    let mut skipped = 0usize;

    for session_id in live_session_ids {
        let agent = {
            let guard = sessions.read().await;
            guard.get(&session_id).cloned()
        };
        let Some(agent) = agent else {
            continue;
        };

        // Only act on idle sessions; a busy session is already making progress.
        // The owned guard doubles as the turn reservation (#1152).
        let Ok(agent_guard) = Arc::clone(&agent).try_lock_owned() else {
            skipped += 1;
            continue;
        };

        if !live_session_owes_continuation(&agent_guard) {
            drop(agent_guard);
            skipped += 1;
            continue;
        }

        let reminder = match super::reload_recovery::pending_directive_for_session(&session_id) {
            Ok(Some(directive)) => directive.continuation_message,
            _ => crate::server::reload_recovery::ReloadContext::interrupted_session_continuation_message(),
        };
        let display_name = agent_guard
            .session_short_name()
            .map(str::to_string)
            .unwrap_or_else(|| session_id[..8.min(session_id.len())].to_string());

        // Best-effort: record that the durable recovery intent was delivered.
        if let Err(error) = super::reload_recovery::mark_delivered_if_matching_continuation(
            &session_id,
            &reminder,
            "resume_all_sessions",
        ) {
            crate::logging::warn(&format!(
                "resume_all_sessions: failed to mark recovery intent delivered for {}: {}",
                session_id, error
            ));
        }

        super::live_turn::spawn_tracked_live_turn(
            &session_id,
            agent_guard,
            String::new(),
            Some(reminder),
            None,
            Some("resuming interrupted session".to_string()),
            super::live_turn::LiveTurnSwarmContext::new(
                swarm_members,
                swarms_by_id,
                event_history,
                event_counter,
                swarm_event_tx,
            ),
        )
        .await;

        resumed_sessions.push(display_name);
    }

    let resumed = resumed_sessions.len();
    let message = if resumed == 0 {
        "No interrupted sessions to resume. All live sessions are idle or already complete.".to_string()
    } else if resumed == 1 {
        format!("Resuming 1 interrupted session: {}.", resumed_sessions[0])
    } else {
        format!(
            "Resuming {} interrupted sessions: {}.",
            resumed,
            resumed_sessions.join(", ")
        )
    };

    crate::logging::info(&format!(
        "resume_all_sessions: resumed={} skipped={} sessions={:?}",
        resumed, skipped, resumed_sessions
    ));

    let _ = client_event_tx.send(ServerEvent::ResumeAllResult {
        id,
        resumed,
        skipped,
        resumed_sessions,
        message,
    });
}

pub(super) fn handle_compact(
    id: u64,
    method: Option<crate::protocol::CompactMethod>,
    agent: &Arc<Mutex<Agent>>,
    client_event_tx: &mpsc::UnboundedSender<ServerEvent>,
) {
    let agent = Arc::clone(agent);
    let tx = client_event_tx.clone();
    tokio::spawn(async move {
        let mut agent_guard = agent.lock().await;
        // Manual compaction can start model work, so it lands an owed resume
        // commit first, like every turn entry point.
        if let Err(error) = blocking_session_io(|| agent_guard.finish_resume_persistence()) {
            drop(agent_guard);
            let _ = tx.send(ServerEvent::Error {
                id,
                message: crate::util::format_error_chain(&error),
                retry_after_secs: Some(1),
            });
            return;
        }
        let session_id = agent_guard.session_id().to_string();
        let (message, success, handoff) = match method {
            Some(crate::protocol::CompactMethod::Handoff) => {
                // The request itself has no cancel signal: one bounded
                // completion decides it and the reply is the outcome. The
                // cancelled outcome belongs to a supervisor that shuts down
                // before the answer arrives, such as an overnight run.
                let cancel = std::sync::atomic::AtomicBool::new(false);
                blocking_session_io(|| handoff_reply(agent_guard.request_handoff_compaction(&cancel)))
            }
            None => {
                let (message, success) = agent_guard.request_manual_compaction();
                (message, success, None)
            }
        };
        drop(agent_guard);

        if success {
            crate::runtime_memory_log::emit_event(
                crate::runtime_memory_log::RuntimeMemoryLogEvent::new(
                    "manual_compaction_requested",
                    "manual_compaction_started",
                )
                .with_session_id(session_id)
                .force_attribution(),
            );
        }

        let result = ServerEvent::CompactResult {
            id,
            message,
            success,
            handoff,
        };
        let _ = tx.send(result);
    });
}

/// Turn one handoff outcome into the reply a client reads: what happened, and
/// whether the request succeeded.
///
/// A provider error is a reported outcome rather than a transport error: the
/// transcript is untouched, and a client that only saw a failure frame could
/// not tell that apart from a boundary that was written.
fn handoff_reply(
    outcome: crate::agent::HandoffOutcome,
) -> (String, bool, Option<crate::protocol::HandoffCompactionReport>) {
    use crate::agent::HandoffOutcome;
    use crate::protocol::HandoffCompactionReport;

    match outcome {
        HandoffOutcome::Committed { covered } => (
            format!("Committed a handoff document covering the first {covered} messages."),
            true,
            Some(HandoffCompactionReport::Committed { covered }),
        ),
        HandoffOutcome::NothingToCover => (
            "Nothing to cover: the recent-token budget keeps every message verbatim.".to_string(),
            true,
            Some(HandoffCompactionReport::NothingToCover),
        ),
        HandoffOutcome::ProviderError(detail) => (
            format!("Handoff compaction failed: {detail}"),
            false,
            Some(HandoffCompactionReport::ProviderError { detail: detail.clone() }),
        ),
        HandoffOutcome::Cancelled => (
            "Handoff compaction was cancelled; the transcript is unchanged.".to_string(),
            false,
            Some(HandoffCompactionReport::Cancelled),
        ),
    }
}
