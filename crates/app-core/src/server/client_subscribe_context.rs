use super::*;

pub(super) fn required_subscribe_working_dir(working_dir: Option<&str>) -> std::result::Result<&str, String> {
    let working_dir = working_dir
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
        .ok_or_else(|| "Subscribe requires the client's working directory".to_string())?;
    if !Path::new(working_dir).is_absolute() {
        return Err("Subscribe working_dir must be an absolute path".to_string());
    }
    Ok(working_dir)
}

pub(super) fn initial_subscribe_working_dir(request: &Request) -> std::result::Result<String, String> {
    match request {
        Request::Subscribe {
            working_dir,
            continue_on_disconnect,
            ..
        } => validated_subscribe_working_dir(working_dir.as_deref(), *continue_on_disconnect).map(str::to_string),
        _ => Err("Client must Subscribe with a working_dir before sending stateful requests".to_string()),
    }
}

/// Why a Subscribe target could not be resolved to one session.
///
/// The two causes answer different operator mistakes: a shared id prefix names
/// several conversations, and a reattachment can carry a working directory the
/// daemon cannot accept. A caller turns either into the client-facing message,
/// so the cause stays typed here instead of collapsing to a string on return.
#[derive(Debug)]
pub(super) enum SubscribeTargetError {
    /// Several sessions share the prefix; picking one would attach elsewhere.
    Prefix(String),
    /// The reattachment's working directory could not be resolved.
    WorkingDir(String),
}

impl std::fmt::Display for SubscribeTargetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Prefix(message) | Self::WorkingDir(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for SubscribeTargetError {}

/// Expand a unique `target_session_id` prefix to the session it names.
///
/// An operator attaching from a list can paste only the distinguishing head of
/// an id. Live sessions in this daemon count as candidates too, because an idle
/// session that has never persisted exists only in memory. A query that names
/// no session is left untouched so the existing unknown-session error is what
/// the client receives. A short or shared prefix is an error here rather than a
/// silent pick: attaching to the wrong conversation is worse than retyping.
pub(super) async fn resolve_target_subscribe_prefix(
    request: &mut Request,
    sessions: &SessionAgents,
) -> std::result::Result<(), SubscribeTargetError> {
    let Request::Subscribe {
        target_session_id: Some(target),
        ..
    } = request
    else {
        return Ok(());
    };
    if target.is_empty() || crate::session::session_exists(target) || sessions.read().await.contains_key(target) {
        return Ok(());
    }
    let mut candidates = horon_agent_base::session_prefix::stored_session_id_prefix_matches(target);
    for live in sessions.read().await.keys() {
        if live.starts_with(target.as_str()) && !candidates.iter().any(|seen| seen == live) {
            candidates.push(live.clone());
        }
    }
    match horon_agent_base::session_prefix::choose_session_prefix_match(target, candidates) {
        Ok(full_id) => {
            if let Request::Subscribe { target_session_id, .. } = request {
                *target_session_id = Some(full_id);
            }
            Ok(())
        }
        Err(error @ horon_agent_base::session_prefix::SessionPrefixError::Ambiguous { .. }) => {
            Err(SubscribeTargetError::Prefix(format!(
                "Subscribe target_session_id {error}; send a longer prefix or the full id"
            )))
        }
        // A prefix that matched something but is too short to identify one
        // session is refused with its own reason, the same answer the harness
        // bridge gives, instead of reading as a nonexistent session.
        Err(error @ horon_agent_base::session_prefix::SessionPrefixError::TooShort) => Err(
            SubscribeTargetError::Prefix(format!("Subscribe target_session_id {error}")),
        ),
        // Nothing on disk or in memory matches this prefix: keep the daemon's
        // own unknown-session answer rather than inventing a second message.
        Err(horon_agent_base::session_prefix::SessionPrefixError::NotFound) => Ok(()),
    }
}

/// Resolve a session id prefix, then the working directory.
///
/// A target id prefix names a session only when it is unique, so pasting the
/// distinguishing head of an id attaches to the right conversation. The prefix
/// runs first because the working-dir lookup matches on the resolved id.
pub(super) async fn resolve_subscribe_target(
    request: &mut Request,
    sessions: &SessionAgents,
    members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
) -> std::result::Result<(), SubscribeTargetError> {
    resolve_target_subscribe_prefix(request, sessions).await?;
    resolve_target_subscribe_working_dir(request, sessions, members)
        .await
        .map_err(SubscribeTargetError::WorkingDir)
}

/// A reattachment names an existing session, not a new client working directory.
///
/// Resolve an omitted cwd before provisional initialization, never from the
/// daemon/bridge process cwd. Idle empty sessions may exist only in memory.
pub(super) async fn resolve_target_subscribe_working_dir(
    request: &mut Request,
    sessions: &SessionAgents,
    members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
) -> std::result::Result<(), String> {
    let Request::Subscribe {
        working_dir,
        target_session_id: Some(target),
        ..
    } = request
    else {
        return Ok(());
    };
    if working_dir.is_some() {
        return Ok(());
    }
    let live = sessions.read().await.get(target).cloned();
    let resolved = if let Some(live) = live {
        // Contention is expected during a turn, not a failed session lookup.
        let idle_cwd = match live.try_lock() {
            Ok(mut agent) => {
                agent.sync_outside_metadata();
                agent.working_dir().map(str::to_string)
            }
            Err(_) => None,
        };
        if idle_cwd.is_some() {
            idle_cwd
        } else {
            // A generating Agent owns its mutex. The member records the same
            // session root, so attaching must not wait for the model turn.
            members
                .read()
                .await
                .get(target)
                .and_then(|member| member.working_dir.as_ref())
                .map(|path| path.to_string_lossy().into_owned())
        }
    } else {
        let session = crate::session::Session::load_startup_stub(target).map_err(|error| {
            format!("Unknown session '{target}' or session could not be loaded for attachment: {error:#}")
        })?;
        session.working_dir
    };
    *working_dir =
        Some(resolved.ok_or_else(|| format!("Unknown session '{target}' or session has no working directory"))?);
    Ok(())
}

pub(super) fn validated_subscribe_working_dir(
    working_dir: Option<&str>,
    remote_continuation: bool,
) -> std::result::Result<&str, String> {
    let working_dir = required_subscribe_working_dir(working_dir)?;
    if remote_continuation && !Path::new(working_dir).is_dir() {
        return Err(format!(
            "Remote working directory must exist and be a directory on the server: {working_dir}"
        ));
    }
    Ok(working_dir)
}

pub(super) fn new_session_system_prompt<'a>(
    provisional_session: bool,
    target_session_id: Option<&str>,
    system_prompt: Option<&'a str>,
) -> Option<&'a str> {
    if provisional_session && target_session_id.is_none() {
        system_prompt
    } else {
        None
    }
}

pub(super) fn initial_subscribe_terminal_env(request: &Request) -> Vec<(String, String)> {
    match request {
        Request::Subscribe { terminal_env, .. } => terminal_env.clone(),
        _ => Vec::new(),
    }
}

/// Start the owned provider warmup for a freshly attached session.
///
/// The snapshot is taken under the session lock and the lock is released before
/// the provider is awaited, so a request arriving mid-warmup never queues behind
/// speculative network work. Callers keep the handle so they can abort it on a
/// route change, on the first real request, on a session switch, or when the
/// connection ends.
pub(super) fn spawn_deferred_prewarm(agent: &Arc<Mutex<Agent>>) -> tokio::task::JoinHandle<()> {
    let snapshot_agent = Arc::clone(agent);
    crate::tool::warm_login_state();
    tokio::spawn(async move {
        let (provider, tools, static_part, context) = {
            let guard = snapshot_agent.lock().await;
            guard.prewarm_snapshot().await
        };
        provider.prewarm_with_context(&tools, &static_part, &context).await;
    })
}

/// Stop the owned warmup and wait for the task to drop, reporting whether one
/// was running.
///
/// The task holds its own `Agent` clone through the provider await, and that
/// clone keeps the session writer alive. `abort()` only schedules the drop, so
/// the join is awaited: when this returns, the reference is gone. Session
/// switches settle the warmup before the handler detaches the old source, and a
/// connection settles it before the close cleanup publishes its barrier.
pub(super) async fn settle_prewarm(prewarm_task: &mut Option<tokio::task::JoinHandle<()>>) -> bool {
    let Some(handle) = prewarm_task.take() else {
        return false;
    };
    handle.abort();
    match handle.await {
        Ok(()) => {}
        Err(error) if error.is_cancelled() => {}
        Err(error) => {
            crate::logging::warn(&format!("Deferred provider warmup ended abnormally: {error}"));
        }
    }
    true
}

/// Start the owned speculative warmup for a connection that may own a fresh
/// session. A target-aware Subscribe that names a session this daemon already
/// knows adopts that Agent instead, so warming the placeholder would be
/// discarded work that can also delay the History replay.
pub(super) async fn initial_prewarm_task(
    request: &Request,
    sessions: &SessionAgents,
    agent: &Arc<Mutex<Agent>>,
) -> Option<tokio::task::JoinHandle<()>> {
    let Request::Subscribe {
        target_session_id: Some(target),
        ..
    } = request
    else {
        return Some(spawn_deferred_prewarm(agent));
    };
    if crate::session::session_exists(target) || sessions.read().await.contains_key(target) {
        return None;
    }
    Some(spawn_deferred_prewarm(agent))
}

#[cfg(test)]
#[path = "client_subscribe_prefix_tests.rs"]
mod subscribe_prefix_tests;
