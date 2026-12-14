//! Process-local peer registry for `subagents` mode (`task` tool children).
//!
//! Unlike `swarm` workers (full daemon `Session` entries in `sessions` and
//! `swarm_members`), `task` children run as in-process `Agent` instances owned
//! by a parent session, both inside `horon-agent serve` and in standalone
//! `horon-agent run`. This registry bridges them onto the same `IrcBus` model:
//! - Inside a daemon, [`super::directory::SwarmDirectory`] and
//!   [`super::delivery::SessionDeliver`] consult this registry alongside
//!   `swarm_members`.
//! - Outside a daemon (standalone `horon-agent run`), [`active_bus_for`]
//!   exposes a scoped standalone `IrcBus` ONLY for sessions participating in an
//!   active `task` family, so unrelated standalone sessions still report the
//!   daemon-required error.

use crate::bus::{Bus, BusEvent, QueuedInputKind};
use futures::future::BoxFuture;
use horon_agent_agent_runtime::{SoftInterruptMessage, SoftInterruptQueue, SoftInterruptSource};
use horon_agent_irc_core::{
    AgentId, Deliver, DeliverResult, Endpoint, IrcBus, IrcLimits, IrcMessage, SenderMeta, format_envelope,
    sanitize_identity,
};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex as StdMutex, MutexGuard, OnceLock};
use std::time::Duration;

const MAX_ROOT_HOPS: usize = 16;
const MAX_HANDLE_CHARS: usize = 48;

#[derive(Clone)]
struct LocalChild {
    session_id: String,
    parent_session_id: String,
    handle: String,
    workspace: Option<String>,
    soft_interrupts: SoftInterruptQueue,
    // Reserve the handle before launching siblings so they can find each
    // other. A queued child cannot reply while all slots are occupied.
    pending_slot: Option<Arc<tokio::sync::Semaphore>>,
    blocks_parent: bool,
}

impl LocalChild {
    fn can_reply(&self) -> bool {
        self.pending_slot
            .as_ref()
            .is_none_or(|slots| slots.available_permits() > 0)
    }
}

#[derive(Clone)]
struct ParentEntry {
    soft_interrupts: Option<SoftInterruptQueue>,
    workspace: Option<String>,
    active_children: usize,
}

#[derive(Default)]
struct LocalPeerRegistry {
    children: HashMap<String, LocalChild>,
    parents: HashMap<String, ParentEntry>,
}

static REGISTRY: LazyLock<StdMutex<LocalPeerRegistry>> = LazyLock::new(|| StdMutex::new(LocalPeerRegistry::default()));

fn lock() -> MutexGuard<'static, LocalPeerRegistry> {
    match REGISTRY.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// RAII registration for one live `task` child. Dropping it unregisters the
/// child, decrements its parent refcount, and purges its bus/hop state.
pub(crate) struct LocalPeerGuard {
    child_session_id: String,
    parent_session_id: String,
    handle: String,
}

impl LocalPeerGuard {
    pub(crate) fn mark_running(&self) {
        if let Some(child) = lock().children.get_mut(&self.child_session_id) {
            child.pending_slot = None;
        }
    }

    pub(crate) fn handle(&self) -> &str {
        &self.handle
    }
}

impl Drop for LocalPeerGuard {
    fn drop(&mut self) {
        let mut reg = lock();
        reg.children.remove(&self.child_session_id);
        let remove_parent = if let Some(parent) = reg.parents.get_mut(&self.parent_session_id) {
            parent.active_children = parent.active_children.saturating_sub(1);
            parent.active_children == 0
        } else {
            false
        };
        if remove_parent {
            reg.parents.remove(&self.parent_session_id);
        }
        drop(reg);
        super::hop::forget(&self.child_session_id);
        if let Some(bus) = horon_agent_irc_core::global::get() {
            bus.forget(&self.child_session_id);
        }
        if let Some(bus) = STANDALONE_TASK_BUS.get() {
            bus.forget(&self.child_session_id);
        }
    }
}

#[derive(Default)]
pub(crate) struct TaskSchedule {
    pub(crate) slots: Option<Arc<tokio::sync::Semaphore>>,
    pub(crate) blocks_parent: bool,
}

/// Reserve a task handle before any sibling starts running.
pub(crate) fn register_child(
    child_session_id: &str,
    parent_session_id: &str,
    requested_handle: &str,
    workspace: Option<String>,
    child_queue: SoftInterruptQueue,
    parent_queue: Option<SoftInterruptQueue>,
    schedule: TaskSchedule,
) -> LocalPeerGuard {
    let mut reg = lock();
    let base_handle = sanitize_handle(requested_handle, child_session_id);
    let handle = allocate_unique_handle(&reg.children, parent_session_id, &base_handle);
    reg.children.insert(
        child_session_id.to_string(),
        LocalChild {
            session_id: child_session_id.to_string(),
            parent_session_id: parent_session_id.to_string(),
            handle: handle.clone(),
            workspace: workspace.clone(),
            soft_interrupts: child_queue,
            pending_slot: schedule.slots,
            blocks_parent: schedule.blocks_parent,
        },
    );
    let entry = reg
        .parents
        .entry(parent_session_id.to_string())
        .or_insert_with(|| ParentEntry {
            soft_interrupts: parent_queue.clone(),
            workspace: workspace.clone(),
            active_children: 0,
        });
    if entry.soft_interrupts.is_none() && parent_queue.is_some() {
        entry.soft_interrupts = parent_queue;
    }
    if entry.workspace.is_none() && workspace.is_some() {
        entry.workspace = workspace;
    }
    entry.active_children += 1;
    LocalPeerGuard {
        child_session_id: child_session_id.to_string(),
        parent_session_id: parent_session_id.to_string(),
        handle,
    }
}

fn sanitize_handle(raw: &str, fallback_session_id: &str) -> String {
    let trimmed = raw.strip_prefix("task:").map(str::trim).unwrap_or(raw).trim();
    let cleaned = sanitize_identity(trimmed, MAX_HANDLE_CHARS);
    if !cleaned.is_empty() && !cleaned.eq_ignore_ascii_case("parent") && !cleaned.eq_ignore_ascii_case("all") {
        cleaned
    } else {
        let short_len = fallback_session_id.len().min(12);
        format!("task-{}", &fallback_session_id[..short_len])
    }
}

fn allocate_unique_handle(children: &HashMap<String, LocalChild>, parent_id: &str, base: &str) -> String {
    let taken = |candidate: &str| {
        children
            .values()
            .any(|child| child.parent_session_id == parent_id && child.handle == candidate)
    };
    if !taken(base) {
        return base.to_string();
    }
    for suffix in 2usize..=10_000 {
        let candidate = format!("{base}-{suffix}");
        if !taken(&candidate) {
            return candidate;
        }
    }
    format!("{base}-extra")
}

/// Walk `parent_session_id` pointers up to the top local root session id.
pub(crate) fn local_root_of(session_id: &str) -> String {
    let reg = lock();
    let mut current = session_id;
    for _ in 0..MAX_ROOT_HOPS {
        match reg.children.get(current) {
            Some(child) => current = &child.parent_session_id,
            None => break,
        }
    }
    current.to_string()
}

fn local_root_locked<'a>(reg: &'a LocalPeerRegistry, mut id: &'a str) -> &'a str {
    for _ in 0..MAX_ROOT_HOPS {
        match reg.children.get(id) {
            Some(child) => id = child.parent_session_id.as_str(),
            None => break,
        }
    }
    id
}

/// Whether `a` and `b` belong to the same active `task` subagent family
/// (parent-child or siblings under the same parent).
pub(crate) fn is_same_local_family(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let reg = lock();
    let a_in_local = reg.children.contains_key(a) || reg.parents.contains_key(a);
    let b_in_local = reg.children.contains_key(b) || reg.parents.contains_key(b);
    if !a_in_local || !b_in_local {
        return false;
    }
    local_root_locked(&reg, a) == local_root_locked(&reg, b)
}

/// Live `task` children currently running under `parent_id`.
pub(crate) fn active_children(parent_id: &str) -> Vec<AgentId> {
    let reg = lock();
    let mut ids: Vec<AgentId> = reg
        .children
        .values()
        .filter(|child| child.parent_session_id == parent_id)
        .map(|child| Arc::from(child.session_id.as_str()))
        .collect();
    ids.sort();
    ids
}

/// Broadcast endpoints for `parent_id`'s live `task` children.
pub(crate) fn child_endpoints(parent_id: &str) -> Vec<Endpoint> {
    let reg = lock();
    let mut endpoints: Vec<Endpoint> = reg
        .children
        .values()
        .filter(|child| child.parent_session_id == parent_id)
        .map(child_to_endpoint)
        .collect();
    endpoints.sort_by(|left, right| left.id.cmp(&right.id));
    endpoints
}

/// Whether `session_id` is a registered `task` child (and therefore not a root).
pub(crate) fn is_local_child(session_id: &str) -> bool {
    lock().children.contains_key(session_id)
}

/// Metadata for a registered `task` child or standalone parent.
pub(crate) fn sender_meta(session_id: &str) -> Option<SenderMeta> {
    let reg = lock();
    if let Some(child) = reg.children.get(session_id) {
        return Some(SenderMeta {
            handle: Some(Arc::from(child.handle.as_str())),
            workspace: child.workspace.as_deref().map(Arc::from),
        });
    }
    if let Some(parent) = reg.parents.get(session_id) {
        return Some(SenderMeta {
            handle: Some(Arc::from("parent")),
            workspace: parent.workspace.as_deref().map(Arc::from),
        });
    }
    None
}

/// Outcome of resolving `target` within `sender`'s local `task` family.
pub(crate) enum LocalResolve {
    Found(Endpoint),
    NotLocal,
    Ambiguous(String),
}

/// Resolve an internal `subagents` peer (`to="parent"`, child session id, or child handle).
pub(crate) fn resolve_family_target(sender: &str, target: &str) -> LocalResolve {
    let reg = lock();
    let sender_child = reg.children.get(sender);
    let sender_parent_entry = reg.parents.get(sender);
    if sender_child.is_none() && sender_parent_entry.is_none() {
        return LocalResolve::NotLocal;
    }

    if target == "parent" {
        if let Some(child) = sender_child {
            let ws = reg
                .parents
                .get(&child.parent_session_id)
                .and_then(|entry| entry.workspace.as_deref())
                .map(Arc::from);
            return LocalResolve::Found(Endpoint {
                id: Arc::from(child.parent_session_id.as_str()),
                handle: Some(Arc::from("parent")),
                parent: None,
                status: Arc::from("running"),
                workspace: ws,
                external: false,
            });
        }
        return LocalResolve::NotLocal;
    }

    let family_root = match sender_child {
        Some(child) => child.parent_session_id.as_str(),
        None => sender,
    };

    if target == family_root {
        let ws = reg
            .parents
            .get(family_root)
            .and_then(|entry| entry.workspace.as_deref())
            .map(Arc::from);
        return LocalResolve::Found(Endpoint {
            id: Arc::from(family_root),
            handle: Some(Arc::from("parent")),
            parent: None,
            status: Arc::from("running"),
            workspace: ws,
            external: false,
        });
    }

    if let Some(child) = reg.children.get(target)
        && child.parent_session_id == family_root
    {
        return LocalResolve::Found(child_to_endpoint(child));
    }

    let mut matching = reg
        .children
        .values()
        .filter(|child| child.parent_session_id == family_root && child.handle == target);
    let Some(first) = matching.next() else {
        return LocalResolve::NotLocal;
    };
    if matching.next().is_some() {
        return LocalResolve::Ambiguous(format!("handle \"{target}\" is ambiguous; use the session id"));
    }
    LocalResolve::Found(child_to_endpoint(first))
}

/// Roster of live `task` family peers visible to `sender`.
pub(crate) fn family_roster(sender: &str) -> Vec<Endpoint> {
    let reg = lock();
    let family_root = match reg.children.get(sender) {
        Some(child) => child.parent_session_id.as_str(),
        None if reg.parents.contains_key(sender) => sender,
        None => return Vec::new(),
    };
    let mut peers = Vec::new();
    if sender != family_root {
        let ws = reg
            .parents
            .get(family_root)
            .and_then(|entry| entry.workspace.as_deref())
            .map(Arc::from);
        peers.push(Endpoint {
            id: Arc::from(family_root),
            handle: Some(Arc::from("parent")),
            parent: None,
            status: Arc::from("running"),
            workspace: ws,
            external: false,
        });
    }
    for child in reg.children.values() {
        if child.parent_session_id == family_root && child.session_id != sender {
            peers.push(child_to_endpoint(child));
        }
    }
    peers.sort_by(|left, right| left.id.cmp(&right.id));
    peers
}

/// Inject an IRC envelope directly into a registered `local_peers` queue.
///
/// Returns `None` when `target_id` is not registered with a queue here.
pub(crate) fn deliver_to_local_queue(target_id: &str, envelope: String, urgent: bool) -> Option<bool> {
    let queue = {
        let reg = lock();
        if let Some(child) = reg.children.get(target_id) {
            Some(child.soft_interrupts.clone())
        } else {
            reg.parents
                .get(target_id)
                .and_then(|parent| parent.soft_interrupts.clone())
        }
    }?;
    let mut pending = match queue.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    pending.push(SoftInterruptMessage {
        content: envelope,
        images: Vec::new(),
        urgent,
        source: SoftInterruptSource::System,
        client_id: None,
        input_id: None,
    });
    drop(pending);
    Bus::global().publish(BusEvent::SessionInputQueued {
        session_id: target_id.to_string(),
        kind: QueuedInputKind::Message,
    });
    Some(true)
}

/// Check if a local `task` child or parent currently has queued soft interrupts.
pub(crate) fn has_pending_input(session_id: &str) -> Option<bool> {
    let queue = {
        let reg = lock();
        if let Some(child) = reg.children.get(session_id) {
            Some(child.soft_interrupts.clone())
        } else {
            reg.parents
                .get(session_id)
                .and_then(|parent| parent.soft_interrupts.clone())
        }
    }?;
    let pending = match queue.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    Some(!pending.is_empty())
}

/// A blocking call cannot resume its parent until its children finish.
/// Keep delivery available even when waiting for a reply cannot make progress.
pub(crate) fn can_respond(session_id: &str) -> Option<bool> {
    let reg = lock();
    if let Some(child) = reg.children.get(session_id) {
        return Some(child.can_reply());
    }
    reg.parents.get(session_id)?;
    Some(
        !reg.children
            .values()
            .any(|child| child.parent_session_id == session_id && child.blocks_parent),
    )
}

/// Only a task child may wait for unsolicited messages from its siblings.
pub(crate) fn child_wait_targets(sender: &str) -> Option<Vec<AgentId>> {
    let reg = lock();
    let me = reg.children.get(sender)?;
    let mut targets = Vec::new();
    if !me.blocks_parent {
        targets.push(Arc::from(me.parent_session_id.as_str()));
    }
    for peer in reg.children.values() {
        if peer.parent_session_id == me.parent_session_id && peer.session_id != sender && peer.can_reply() {
            targets.push(Arc::from(peer.session_id.as_str()));
        }
    }
    Some(targets)
}

/// Remove any parent tracking if a session is forgotten while no children remain.
pub(crate) fn forget_session(session_id: &str) {
    let mut reg = lock();
    reg.children.remove(session_id);
    if let Some(parent) = reg.parents.get(session_id)
        && parent.active_children == 0
    {
        reg.parents.remove(session_id);
    }
}

fn child_to_endpoint(child: &LocalChild) -> Endpoint {
    Endpoint {
        id: Arc::from(child.session_id.as_str()),
        handle: Some(Arc::from(child.handle.as_str())),
        parent: Some(Arc::from(child.parent_session_id.as_str())),
        status: Arc::from(if child.can_reply() { "running" } else { "queued" }),
        workspace: child.workspace.as_deref().map(Arc::from),
        external: false,
    }
}

// ---------------------------------------------------------------------------
// Scoped standalone bus for `horon-agent run` (no daemon installed)
// ---------------------------------------------------------------------------

static STANDALONE_TASK_BUS: OnceLock<Arc<IrcBus>> = OnceLock::new();

fn standalone_bus() -> &'static Arc<IrcBus> {
    STANDALONE_TASK_BUS.get_or_init(|| {
        let config = crate::config::config().irc.clamped();
        let limits = IrcLimits {
            mailbox_cap: config.mailbox_cap,
            max_body_bytes: config.max_body_bytes,
            wait_max: Duration::from_secs(config.wait_max_secs),
            broadcast_concurrency: config.broadcast_concurrency,
            peer_rate_limit: config.peer_rate_limit,
            peer_rate_window: Duration::from_secs(config.peer_rate_window_secs),
            max_auto_turns: config.max_auto_turns,
        };
        let directory = Arc::new(super::directory::SwarmDirectory::new(Arc::new(
            tokio::sync::RwLock::new(HashMap::new()),
        )));
        IrcBus::new(limits, directory, Arc::new(LocalOnlyDeliver))
    })
}

/// Return the IRC bus active for `session_id`: the daemon's global bus if one
/// is installed, otherwise the standalone `task` family bus ONLY when
/// `session_id` participates in a live `task` family.
pub(crate) fn active_bus_for(session_id: &str) -> Option<Arc<IrcBus>> {
    if let Some(bus) = horon_agent_irc_core::global::get() {
        return Some(bus);
    }
    let participating = {
        let reg = lock();
        reg.children.contains_key(session_id) || reg.parents.contains_key(session_id)
    };
    participating.then(|| Arc::clone(standalone_bus()))
}

struct LocalOnlyDeliver;

impl Deliver for LocalOnlyDeliver {
    fn deliver<'a>(
        &'a self,
        target: &'a Endpoint,
        message: &'a IrcMessage,
        from_parent: bool,
    ) -> BoxFuture<'a, DeliverResult> {
        Box::pin(async move {
            let envelope = format_envelope(message, message.from_handle.as_deref());
            let urgent = from_parent && !message.broadcast && !message.progress;
            match deliver_to_local_queue(target.id.as_ref(), envelope, urgent) {
                Some(true) => DeliverResult::Injected,
                Some(false) => DeliverResult::Errored("soft interrupt queue rejected the message".to_string()),
                None => DeliverResult::Errored(format!("agent \"{}\" has no live local queue", target.id)),
            }
        })
    }

    fn has_pending_input<'a>(&'a self, agent: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async move { has_pending_input(agent).unwrap_or(false) })
    }

    fn can_respond<'a>(&'a self, agent: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async move { can_respond(agent).unwrap_or(false) })
    }
}
