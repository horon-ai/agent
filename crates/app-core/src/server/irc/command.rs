//! Lock-free `/irc` runtime command (`status`, `peers`, `allow`, `deny`,
//! `revoke`, `policy`).
//!
//! Runs through [`crate::server::session_resources::lock_free`] without
//! acquiring the session's `Agent` mutex, so an operator can inspect peers or
//! grant/revoke external IRC permissions even while a turn is running.

use super::consent::{self, ConsentStatusSnapshot};
use super::{hop, local_peers};
use crate::config::IrcExternalPolicy;
use crate::server::SwarmMember;
use anyhow::{Result, bail};
use horon_agent_irc_core::{IrcBus, IrcStats};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use tokio::sync::RwLock;

type MembersRef = Arc<RwLock<HashMap<String, SwarmMember>>>;

static REGISTERED_MEMBERS: LazyLock<StdMutex<Option<MembersRef>>> = LazyLock::new(|| StdMutex::new(None));

/// Share the live daemon's `swarm_members` map with the lock-free `/irc` command.
pub(super) fn register_members(members: MembersRef) {
    let mut slot = match REGISTERED_MEMBERS.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    *slot = Some(members);
}

#[cfg(test)]
pub(super) fn clear_registered_members_for_tests() {
    let mut slot = match REGISTERED_MEMBERS.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    *slot = None;
}

fn current_members() -> Option<MembersRef> {
    let slot = match REGISTERED_MEMBERS.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    slot.clone()
}

/// Execute `/irc [status|peers|allow|deny|revoke|policy] ...` lock-free.
pub(crate) async fn execute(session_id: &str, args: &[String]) -> Result<(Value, String)> {
    let subcommand = args.first().map(|arg| arg.trim().to_ascii_lowercase());
    match subcommand.as_deref() {
        None | Some("status") | Some("show") => status(session_id).await,
        Some("peers") | Some("list") => peers(session_id).await,
        Some("allow") => allow(session_id, &args[1..]).await,
        Some("deny") | Some("block") => deny(session_id, &args[1..]).await,
        Some("revoke") => revoke(session_id, &args[1..]).await,
        Some("policy") => policy(session_id, &args[1..]).await,
        Some(other) => bail!(
            "Unknown /irc subcommand \"{other}\". Usage: /irc [status | peers | allow <peer|--workspace|--all> [--once] | deny <peer> | revoke <peer|--workspace|--all> | policy <ask|allow|deny|confirm|default>]"
        ),
    }
}

async fn resolve_root_and_workspace(session_id: &str) -> (String, Option<String>) {
    if let Some(members_lock) = current_members() {
        let members = members_lock.read().await;
        let root = consent::resolve_root_session(session_id, Some(&members));
        let ws = members
            .get(&root)
            .or_else(|| members.get(session_id))
            .and_then(|member| member.working_dir.as_ref())
            .map(|dir| dir.to_string_lossy().into_owned());
        return (root, ws);
    }
    let root = consent::resolve_root_session(session_id, None);
    let ws = local_peers::sender_meta(&root)
        .or_else(|| local_peers::sender_meta(session_id))
        .and_then(|meta| meta.workspace)
        .map(|ws| ws.to_string());
    (root, ws)
}

async fn resolve_peer_root(caller_session_id: &str, target_spec: &str) -> Result<String> {
    let trimmed = target_spec.trim();
    if trimmed.is_empty() {
        bail!("Peer session id or handle is required");
    }
    if let Some(members_lock) = current_members() {
        let members = members_lock.read().await;
        if members.contains_key(trimmed) {
            return Ok(consent::resolve_root_session(trimmed, Some(&members)));
        }
        let mut matches = members.values().filter(|member| {
            member.session_id != caller_session_id
                && (member.friendly_name.as_deref() == Some(trimmed) || member.task_label.as_deref() == Some(trimmed))
        });
        if let Some(first) = matches.next() {
            if matches.next().is_some() {
                bail!("Peer handle \"{trimmed}\" is ambiguous; pass the exact session id");
            }
            return Ok(consent::resolve_root_session(&first.session_id, Some(&members)));
        }
    }
    // Allow pre-authorizing or revoking by explicit session id even if the peer
    // is not yet in the member map (or already exited).
    Ok(trimmed.to_string())
}

async fn status(session_id: &str) -> Result<(Value, String)> {
    let (root, workspace) = resolve_root_and_workspace(session_id).await;
    let snapshot = consent::registry().status_snapshot(&root);
    let bus = local_peers::active_bus_for(session_id);
    let stats = match bus.as_ref() {
        Some(bus) => bus.stats(),
        None => IrcStats::default(),
    };
    let unread = bus.as_ref().map(|bus| bus.unread_count(session_id)).unwrap_or(0);
    let auto_turns = hop::consecutive_count(session_id);
    let cfg = crate::config::config().irc.clamped();
    let data = status_json(
        session_id,
        workspace.as_deref(),
        &snapshot,
        &stats,
        unread,
        auto_turns,
        cfg.max_auto_turns,
    );
    let message = render_status(
        session_id,
        workspace.as_deref(),
        &snapshot,
        &stats,
        unread,
        auto_turns,
        cfg.max_auto_turns,
        bus.is_some(),
    );
    Ok((data, message))
}

async fn peers(session_id: &str) -> Result<(Value, String)> {
    let (root, _) = resolve_root_and_workspace(session_id).await;
    let bus = local_peers::active_bus_for(session_id);
    let (internal, external) = match bus.as_ref() {
        Some(bus) => {
            let internal = bus.directory().roster(session_id).await;
            let external = bus.directory().external_roster(session_id).await;
            (internal, external)
        }
        None => (local_peers::family_roster(session_id), Vec::new()),
    };

    let internal_json: Vec<Value> = internal
        .iter()
        .map(|ep| {
            json!({
                "session_id": ep.id.as_ref(),
                "handle": ep.handle.as_deref(),
                "status": ep.status.as_ref(),
                "parent": ep.parent.as_deref(),
            })
        })
        .collect();
    let external_json: Vec<Value> = external
        .iter()
        .map(|peer| {
            let blocked = consent::registry().is_blocked(&root, peer.session_id.as_ref());
            let access = if blocked {
                "blocked"
            } else if peer.allowed {
                "allowed"
            } else {
                "ask"
            };
            json!({
                "session_id": peer.session_id.as_ref(),
                "handle": peer.handle.as_deref(),
                "workspace": peer.workspace.as_deref(),
                "status": peer.status.as_ref(),
                "access": access,
            })
        })
        .collect();

    let mut lines = Vec::new();
    lines.push("Internal peers (subagents + swarm):".to_string());
    if internal.is_empty() {
        lines.push("  (none)".to_string());
    } else {
        for ep in &internal {
            lines.push(format!(
                "  {}  handle={}  status={}  parent={}",
                ep.id,
                ep.handle.as_deref().unwrap_or("-"),
                ep.status,
                ep.parent.as_deref().unwrap_or("-"),
            ));
        }
    }
    lines.push("External sessions:".to_string());
    if external.is_empty() {
        lines.push("  (none)".to_string());
    } else {
        for peer in &external {
            let blocked = consent::registry().is_blocked(&root, peer.session_id.as_ref());
            let access = if blocked {
                "blocked"
            } else if peer.allowed {
                "allowed"
            } else {
                "ask"
            };
            lines.push(format!(
                "  {}  handle={}  status={}  [{}]  workspace={}",
                peer.session_id,
                peer.handle.as_deref().unwrap_or("-"),
                peer.status,
                access,
                peer.workspace.as_deref().unwrap_or("-"),
            ));
        }
    }

    let data = json!({
        "session_id": session_id,
        "root_session_id": root,
        "internal_peers": internal_json,
        "external_peers": external_json,
    });
    Ok((data, lines.join("\n")))
}

async fn allow(session_id: &str, args: &[String]) -> Result<(Value, String)> {
    if args.is_empty() {
        bail!("Usage: /irc allow <peer-id-or-handle> [--once] | /irc allow --workspace [path] | /irc allow --all");
    }
    if let Some(reason) = consent::hosting_blocks_external_irc() {
        bail!("{reason}");
    }
    let (root, workspace) = resolve_root_and_workspace(session_id).await;
    let first = args[0].trim();
    match first {
        "--all" => {
            consent::registry().allow_all(&root);
            Ok((
                json!({"action": "allow", "scope": "all", "root_session_id": root}),
                format!("Allowed external IRC from all sessions for root {root}."),
            ))
        }
        "--workspace" => {
            let target_ws = args.get(1).map(String::as_str).or(workspace.as_deref());
            let Some(raw_ws) = target_ws else {
                bail!("No working directory recorded for this session; pass `/irc allow --workspace <path>`");
            };
            let Some(canonical) = consent::registry().allow_workspace(&root, raw_ws) else {
                bail!("Workspace path is empty");
            };
            Ok((
                json!({"action": "allow", "scope": "workspace", "root_session_id": root, "workspace": canonical}),
                format!("Allowed external IRC for sessions in workspace {canonical}."),
            ))
        }
        peer => {
            let once = args.iter().skip(1).any(|flag| flag == "--once");
            let peer_root = resolve_peer_root(session_id, peer).await?;
            if peer_root == root {
                bail!("Session {peer_root} is already your own root session");
            }
            if once {
                consent::registry().allow_once(&root, &peer_root);
                Ok((
                    json!({"action": "allow", "scope": "once", "root_session_id": root, "peer_root": peer_root}),
                    format!("Allowed one external IRC exchange (+ 1 reply) with {peer_root}."),
                ))
            } else {
                consent::registry().allow_peer(&root, &peer_root);
                Ok((
                    json!({"action": "allow", "scope": "session", "root_session_id": root, "peer_root": peer_root}),
                    format!("Allowed bidirectional external IRC between {root} and {peer_root}."),
                ))
            }
        }
    }
}

async fn deny(session_id: &str, args: &[String]) -> Result<(Value, String)> {
    let Some(peer) = args.first() else {
        bail!("Usage: /irc deny <peer-id-or-handle>");
    };
    let (root, _) = resolve_root_and_workspace(session_id).await;
    let peer_root = resolve_peer_root(session_id, peer).await?;
    if peer_root == root {
        bail!("Cannot block your own root session");
    }
    consent::registry().deny_peer(&root, &peer_root);
    Ok((
        json!({"action": "deny", "root_session_id": root, "peer_root": peer_root}),
        format!("Blocked external IRC between {root} and {peer_root}."),
    ))
}

async fn revoke(session_id: &str, args: &[String]) -> Result<(Value, String)> {
    let Some(first) = args.first().map(|arg| arg.trim()) else {
        bail!("Usage: /irc revoke <peer-id-or-handle> | /irc revoke --workspace [path] | /irc revoke --all");
    };
    let (root, _) = resolve_root_and_workspace(session_id).await;
    match first {
        "--all" => {
            let changed = consent::registry().revoke_all(&root);
            let msg = if changed {
                format!("Revoked all external IRC grants for root {root}.")
            } else {
                format!("No active external IRC grants to revoke for root {root}.")
            };
            Ok((
                json!({"action": "revoke", "scope": "all", "root_session_id": root, "changed": changed}),
                msg,
            ))
        }
        "--workspace" => {
            let path = args.get(1).map(String::as_str);
            let changed = consent::registry().revoke_workspace(&root, path);
            let msg = if changed {
                format!("Revoked external IRC workspace grant(s) for root {root}.")
            } else {
                format!("No matching external IRC workspace grant found for root {root}.")
            };
            Ok((
                json!({"action": "revoke", "scope": "workspace", "root_session_id": root, "changed": changed}),
                msg,
            ))
        }
        peer => {
            let peer_root = resolve_peer_root(session_id, peer).await?;
            let changed = consent::registry().revoke_peer(&root, &peer_root);
            let msg = if changed {
                format!("Revoked external IRC grant/block between {root} and {peer_root}.")
            } else {
                format!("No external IRC grant or block existed between {root} and {peer_root}.")
            };
            Ok((
                json!({"action": "revoke", "scope": "session", "root_session_id": root, "peer_root": peer_root, "changed": changed}),
                msg,
            ))
        }
    }
}

async fn policy(session_id: &str, args: &[String]) -> Result<(Value, String)> {
    let (root, _) = resolve_root_and_workspace(session_id).await;
    let Some(raw) = args.first().map(|arg| arg.trim()) else {
        let effective = consent::registry().effective_policy(&root);
        return Ok((
            json!({"action": "policy", "root_session_id": root, "policy": effective.as_str()}),
            format!("External IRC policy for {root}: {}", effective.as_str()),
        ));
    };
    if raw.eq_ignore_ascii_case("default") || raw.eq_ignore_ascii_case("reset") {
        consent::registry().set_policy(&root, None);
        let effective = consent::registry().effective_policy(&root);
        return Ok((
            json!({"action": "policy", "root_session_id": root, "policy": effective.as_str(), "override": false}),
            format!(
                "Reset external IRC policy for {root} to config default ({}).",
                effective.as_str()
            ),
        ));
    }
    let Some(parsed) = IrcExternalPolicy::parse(raw) else {
        bail!("Unknown IRC policy \"{raw}\". Valid values: ask, allow, deny, confirm, default");
    };
    consent::registry().set_policy(&root, Some(parsed));
    Ok((
        json!({"action": "policy", "root_session_id": root, "policy": parsed.as_str(), "override": true}),
        format!("Set external IRC policy for {root} to {}.", parsed.as_str()),
    ))
}

fn status_json(
    session_id: &str,
    workspace: Option<&str>,
    snapshot: &ConsentStatusSnapshot,
    stats: &IrcStats,
    unread: usize,
    auto_turns: u32,
    max_auto_turns: u32,
) -> Value {
    json!({
        "session_id": session_id,
        "root_session_id": snapshot.root_session_id,
        "workspace": workspace,
        "external_policy": snapshot.effective_policy.as_str(),
        "policy_override": snapshot.policy_override.map(IrcExternalPolicy::as_str),
        "hosting_blocked": snapshot.hosting_blocked,
        "allow_all": snapshot.allow_all,
        "allowed_peers": snapshot.allowed_peers,
        "allowed_workspaces": snapshot.allowed_workspaces,
        "blocked_peers": snapshot.blocked_peers,
        "external_wake_budget": {
            "used": snapshot.wake_used,
            "limit": snapshot.wake_limit,
            "window_secs": snapshot.wake_window_secs,
        },
        "auto_turns": {
            "consecutive": auto_turns,
            "max": max_auto_turns,
        },
        "unread": unread,
        "stats": {
            "sent": stats.sent,
            "mailbox_high_water": stats.mailbox_high_water,
            "mailbox_dropped": stats.mailbox_dropped,
            "waiters_live": stats.waiters_live,
            "deduplicated": stats.deduplicated,
            "rate_limited": stats.rate_limited,
            "loop_blocked": stats.loop_blocked,
        },
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "status formatting takes the pre-fetched snapshot fields directly without introducing a one-off wrapper"
)]
fn render_status(
    session_id: &str,
    workspace: Option<&str>,
    snapshot: &ConsentStatusSnapshot,
    stats: &IrcStats,
    unread: usize,
    auto_turns: u32,
    max_auto_turns: u32,
    bus_active: bool,
) -> String {
    let mut lines = vec![
        format!(
            "IRC status for session {session_id} (root: {})",
            snapshot.root_session_id
        ),
        format!("Bus: {}", if bus_active { "active" } else { "inactive (standalone)" }),
        format!(
            "External policy: {}{}",
            snapshot.effective_policy.as_str(),
            if snapshot.policy_override.is_some() {
                " (session override)"
            } else {
                " (config default)"
            }
        ),
    ];
    if snapshot.hosting_blocked {
        lines.push("Hosting gate: external IRC disabled in shared-worker mode".to_string());
    }
    if let Some(ws) = workspace {
        lines.push(format!("Workspace: {ws}"));
    }
    lines.push(format!(
        "Grants: allow_all={}, peers=[{}], workspaces=[{}]",
        snapshot.allow_all,
        snapshot.allowed_peers.join(", "),
        snapshot.allowed_workspaces.join(", "),
    ));
    if !snapshot.blocked_peers.is_empty() {
        lines.push(format!("Blocked peers: {}", snapshot.blocked_peers.join(", ")));
    }
    lines.push(format!(
        "Budgets: external_wakes={}/{} ({}s), consecutive_auto_turns={}/{}, unread={}",
        snapshot.wake_used, snapshot.wake_limit, snapshot.wake_window_secs, auto_turns, max_auto_turns, unread
    ));
    lines.push(format!(
        "Bus counters: sent={}, dedup={}, rate_limited={}, loop_blocked={}, dropped={}",
        stats.sent, stats.deduplicated, stats.rate_limited, stats.loop_blocked, stats.mailbox_dropped
    ));
    lines.join("\n")
}

/// Helper used by tests or callers that already hold an `IrcBus` reference.
#[allow(dead_code)]
pub(crate) fn _bus_ref(_bus: &IrcBus) {}
