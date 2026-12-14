//! Address resolution, visibility, and external-session authorization for the
//! IRC bus across both `subagents` (`local_peers`) and `swarm` (`swarm_members`)
//! modes.

use super::super::SwarmMember;
use super::super::swarm::swarm_is_self_or_ancestor;
use super::consent::{self, ExternalAuthRequest};
use super::local_peers::{self, LocalResolve};
use futures::future::BoxFuture;
use horon_agent_irc_core::{AgentId, Directory, Endpoint, ExternalPeerInfo, IrcAuthorizeError, SenderMeta};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock as StdRwLock};
use tokio::sync::RwLock;

/// Resolves IRC addresses against the daemon's live swarm members and active
/// `subagents` (`task`) local peers.
pub(super) struct SwarmDirectory {
    members: Arc<RwLock<HashMap<String, SwarmMember>>>,
    /// Synchronous metadata cache updated whenever `members` is read, keeping
    /// `Directory::sender_meta` lock-cheap and allocation-free on the hot path.
    meta_cache: StdRwLock<HashMap<String, SenderMeta>>,
}

impl SwarmDirectory {
    pub(super) fn new(members: Arc<RwLock<HashMap<String, SwarmMember>>>) -> Self {
        Self {
            members,
            meta_cache: StdRwLock::new(HashMap::new()),
        }
    }

    fn cache_member_meta(&self, member: &SwarmMember) {
        let meta = member_sender_meta(member);
        let mut cache = match self.meta_cache.write() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        cache.insert(member.session_id.clone(), meta);
    }
}

fn member_handle(member: &SwarmMember) -> Option<&str> {
    member
        .friendly_name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| member.task_label.as_deref().filter(|label| !label.trim().is_empty()))
}

fn member_workspace(member: &SwarmMember) -> Option<String> {
    member
        .working_dir
        .as_ref()
        .map(|dir| dir.to_string_lossy().into_owned())
}

fn member_sender_meta(member: &SwarmMember) -> SenderMeta {
    SenderMeta {
        handle: member_handle(member).map(Arc::from),
        workspace: member_workspace(member).map(|ws| Arc::from(ws.as_str())),
    }
}

fn endpoint(member: &SwarmMember, external: bool) -> Endpoint {
    Endpoint {
        id: Arc::from(member.session_id.as_str()),
        handle: member_handle(member).map(Arc::from),
        parent: member.report_back_to_session_id.as_deref().map(Arc::from),
        status: Arc::from(member.status.as_str()),
        workspace: member_workspace(member).map(|ws| Arc::from(ws.as_str())),
        external,
    }
}

fn terminal(status: &str) -> bool {
    matches!(status, "stopped" | "failed" | "completed")
}

/// Whether two swarm members belong to the same internal swarm/tree:
/// they share a `swarm_id`, or one has `report_back_to_session_id` pointing at
/// the other.
fn visible_swarm(from: &SwarmMember, to: &SwarmMember) -> bool {
    let same_swarm = matches!(
        (from.swarm_id.as_deref(), to.swarm_id.as_deref()),
        (Some(left), Some(right)) if left == right
    );
    same_swarm
        || from.report_back_to_session_id.as_deref() == Some(to.session_id.as_str())
        || to.report_back_to_session_id.as_deref() == Some(from.session_id.as_str())
}

fn match_member_label(member: &SwarmMember, target: &str) -> bool {
    member.friendly_name.as_deref() == Some(target) || member.task_label.as_deref() == Some(target)
}

enum LabelMatch<'a> {
    Found(&'a SwarmMember),
    None,
    Ambiguous,
}

fn find_unique_by_label<'a, I>(mut iter: I) -> LabelMatch<'a>
where
    I: Iterator<Item = &'a SwarmMember>,
{
    let Some(first) = iter.next() else {
        return LabelMatch::None;
    };
    if iter.next().is_some() {
        return LabelMatch::Ambiguous;
    }
    LabelMatch::Found(first)
}

impl Directory for SwarmDirectory {
    fn resolve<'a>(&'a self, sender: &'a str, target: &'a str) -> BoxFuture<'a, Result<Endpoint, String>> {
        Box::pin(async move {
            // Tier 1: `subagents` (`task`) local family (zero-prompt internal).
            match local_peers::resolve_family_target(sender, target) {
                LocalResolve::Found(local_endpoint) => return Ok(local_endpoint),
                LocalResolve::Ambiguous(reason) => return Err(reason),
                LocalResolve::NotLocal => {}
            }

            let members = self.members.read().await;
            // For a `task` subagent addressing a daemon swarm or external peer,
            // anchor visibility checks on its local root session in `members`.
            let local_root = local_peers::local_root_of(sender);
            let from = members.get(sender).or_else(|| {
                if local_root != sender {
                    members.get(&local_root)
                } else {
                    None
                }
            });
            let Some(from) = from else {
                return Err(format!("Unknown agent \"{target}\" - use irc action=list"));
            };
            self.cache_member_meta(from);

            // `to="parent"` alias for `swarm` workers via `report_back_to_session_id`.
            if target == "parent" {
                let Some(parent_id) = from.report_back_to_session_id.as_deref() else {
                    return Err("this session has no parent session".to_string());
                };
                let parent = members
                    .get(parent_id)
                    .ok_or_else(|| format!("Unknown agent \"{parent_id}\" - use irc action=list"))?;
                return Ok(endpoint(parent, false));
            }

            // Tier 2a: exact session id in `members` (internal if visible_swarm or local family, else external).
            if let Some(member) = members.get(target) {
                let is_internal = visible_swarm(from, member) || local_peers::is_same_local_family(sender, target);
                return Ok(endpoint(member, !is_internal));
            }

            // Tier 2b: internal swarm handle (`friendly_name` or `task_label`).
            match find_unique_by_label(
                members
                    .values()
                    .filter(|member| visible_swarm(from, member) && match_member_label(member, target)),
            ) {
                LabelMatch::Found(internal_match) => return Ok(endpoint(internal_match, false)),
                LabelMatch::Ambiguous => {
                    return Err(format!("handle \"{target}\" is ambiguous; use the session id"));
                }
                LabelMatch::None => {}
            }

            // Tier 3: external session handle (`friendly_name` or `task_label`) outside caller's swarm.
            match find_unique_by_label(
                members
                    .values()
                    .filter(|member| !visible_swarm(from, member) && match_member_label(member, target)),
            ) {
                LabelMatch::Found(external_match) => return Ok(endpoint(external_match, true)),
                LabelMatch::Ambiguous => {
                    return Err(format!("handle \"{target}\" is ambiguous; use the session id"));
                }
                LabelMatch::None => {}
            }

            Err(format!("Unknown agent \"{target}\" - use irc action=list"))
        })
    }

    fn broadcast_targets<'a>(&'a self, sender: &'a str) -> BoxFuture<'a, Result<Vec<Endpoint>, String>> {
        Box::pin(async move {
            if local_peers::is_local_child(sender) {
                return Err("only a root session can broadcast".to_string());
            }
            let members = self.members.read().await;
            let from = members.get(sender);
            if let Some(from) = from {
                self.cache_member_meta(from);
                if from.report_back_to_session_id.is_some() {
                    return Err("only a root session can broadcast".to_string());
                }
            } else if local_peers::active_children(sender).is_empty() {
                return Err(format!("Unknown agent \"{sender}\" - use irc action=list"));
            }

            let mut seen = HashSet::new();
            let mut targets: Vec<Endpoint> = Vec::new();
            if from.is_some() {
                for member in members.values() {
                    if member.session_id != sender
                        && !terminal(&member.status)
                        && swarm_is_self_or_ancestor(&members, sender, &member.session_id)
                        && seen.insert(member.session_id.clone())
                    {
                        targets.push(endpoint(member, false));
                    }
                }
            }
            for child in local_peers::child_endpoints(sender) {
                if seen.insert(child.id.to_string()) {
                    targets.push(child);
                }
            }
            targets.sort_by(|left, right| left.id.cmp(&right.id));
            Ok(targets)
        })
    }

    fn roster<'a>(&'a self, sender: &'a str) -> BoxFuture<'a, Vec<Endpoint>> {
        Box::pin(async move {
            let mut seen = HashSet::new();
            let mut peers: Vec<Endpoint> = Vec::new();
            for local in local_peers::family_roster(sender) {
                if seen.insert(local.id.to_string()) {
                    peers.push(local);
                }
            }
            let members = self.members.read().await;
            let local_root = local_peers::local_root_of(sender);
            let from = members.get(sender).or_else(|| {
                if local_root != sender {
                    members.get(&local_root)
                } else {
                    None
                }
            });
            if let Some(from) = from {
                self.cache_member_meta(from);
                for member in members.values() {
                    if member.session_id != sender
                        && visible_swarm(from, member)
                        && seen.insert(member.session_id.clone())
                    {
                        peers.push(endpoint(member, false));
                    }
                }
            }
            peers.sort_by(|left, right| left.id.cmp(&right.id));
            peers
        })
    }

    fn sender_meta(&self, sender: &str) -> SenderMeta {
        if let Some(meta) = local_peers::sender_meta(sender) {
            // If `sender` is a daemon root with a friendly name, prefer its swarm handle over generic "parent".
            if meta.handle.as_deref() != Some("parent") {
                return meta;
            }
        }
        if let Ok(members) = self.members.try_read()
            && let Some(member) = members.get(sender)
        {
            return member_sender_meta(member);
        }
        let cache = match self.meta_cache.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(cached) = cache.get(sender) {
            return cached.clone();
        }
        drop(cache);
        if let Some(meta) = local_peers::sender_meta(sender) {
            return meta;
        }
        SenderMeta {
            handle: None,
            workspace: None,
        }
    }

    fn active_children<'a>(&'a self, sender: &'a str) -> BoxFuture<'a, Vec<AgentId>> {
        Box::pin(async move {
            let mut seen = HashSet::new();
            let mut children = Vec::new();
            for local_child in local_peers::active_children(sender) {
                if seen.insert(local_child.to_string()) {
                    children.push(local_child);
                }
            }
            let members = self.members.read().await;
            for member in members.values() {
                if member.report_back_to_session_id.as_deref() == Some(sender)
                    && !terminal(&member.status)
                    && seen.insert(member.session_id.clone())
                {
                    children.push(Arc::from(member.session_id.as_str()));
                }
            }
            children.sort();
            children
        })
    }

    fn wait_targets<'a>(&'a self, sender: &'a str) -> BoxFuture<'a, Vec<AgentId>> {
        match local_peers::child_wait_targets(sender) {
            Some(targets) => Box::pin(async move { targets }),
            None => self.active_children(sender),
        }
    }

    fn external_roster<'a>(&'a self, sender: &'a str) -> BoxFuture<'a, Vec<ExternalPeerInfo>> {
        Box::pin(async move {
            if consent::hosting_blocks_external_irc().is_some() {
                return Vec::new();
            }
            let members = self.members.read().await;
            let sender_root = consent::resolve_root_session(sender, Some(&members));
            let Some(from) = members.get(&sender_root).or_else(|| members.get(sender)) else {
                return Vec::new();
            };
            let sender_ws = member_workspace(from);
            let mut external = Vec::new();
            for member in members.values() {
                if member.session_id == sender || member.session_id == sender_root || terminal(&member.status) {
                    continue;
                }
                if visible_swarm(from, member) {
                    continue;
                }
                // Show external root sessions (or sessions without an internal owner) to keep the directory crisp.
                if member.report_back_to_session_id.is_some() {
                    continue;
                }
                let target_root = consent::resolve_root_session(&member.session_id, Some(&members));
                let target_ws = member_workspace(member);
                let allowed = consent::registry().is_preauthorized(
                    &sender_root,
                    &target_root,
                    sender_ws.as_deref(),
                    target_ws.as_deref(),
                );
                external.push(ExternalPeerInfo {
                    session_id: Arc::from(member.session_id.as_str()),
                    handle: member_handle(member).map(Arc::from),
                    workspace: target_ws.map(|ws| Arc::from(ws.as_str())),
                    status: Arc::from(member.status.as_str()),
                    allowed,
                });
            }
            external.sort_by(|left, right| left.session_id.cmp(&right.session_id));
            external
        })
    }

    fn authorize<'a>(
        &'a self,
        sender: &'a str,
        target: &'a Endpoint,
        body_preview: &'a str,
    ) -> BoxFuture<'a, Result<(), IrcAuthorizeError>> {
        Box::pin(async move {
            let auth_req = {
                let members = self.members.read().await;
                let sender_root = consent::resolve_root_session(sender, Some(&members));
                let target_root = consent::resolve_root_session(target.id.as_ref(), Some(&members));
                let sender_member = members.get(sender).or_else(|| members.get(&sender_root));
                let target_member = members.get(target.id.as_ref()).or_else(|| members.get(&target_root));
                let sender_local = local_peers::sender_meta(sender);
                let sender_handle = sender_local
                    .as_ref()
                    .and_then(|meta| meta.handle.as_deref())
                    .filter(|name| *name != "parent")
                    .map(str::to_string)
                    .or_else(|| sender_member.and_then(member_handle).map(str::to_string));
                let sender_workspace = sender_member
                    .and_then(member_workspace)
                    .or_else(|| sender_local.and_then(|meta| meta.workspace.map(|ws| ws.to_string())));
                let target_handle = target
                    .handle
                    .as_deref()
                    .map(str::to_string)
                    .or_else(|| target_member.and_then(member_handle).map(str::to_string));
                let target_workspace = target
                    .workspace
                    .as_deref()
                    .map(str::to_string)
                    .or_else(|| target_member.and_then(member_workspace));
                ExternalAuthRequest {
                    sender_session_id: sender.to_string(),
                    sender_root,
                    sender_handle,
                    sender_workspace,
                    target_session_id: target.id.to_string(),
                    target_root,
                    target_handle,
                    target_workspace,
                    body_preview: body_preview.to_string(),
                }
            };
            consent::registry().authorize(auth_req).await
        })
    }
}
