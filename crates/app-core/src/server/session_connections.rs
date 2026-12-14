//! Connected user sessions, not daemon-owned agents or persisted lifecycle state.
use super::{ClientConnectionInfo, SwarmMember};
use crate::protocol::ServerEvent;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use tokio::sync::RwLock;

fn connected_user_ids(
    connected: impl IntoIterator<Item = String>,
    members: &HashMap<String, SwarmMember>,
) -> Vec<String> {
    connected
        .into_iter()
        .filter(|id| !id.is_empty() && members.get(id).is_none_or(|member| !member.is_headless))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Snapshot connections without taking any agent lock, including during a turn.
/// Bare loaded agents and headless swarm workers do not imply an open user client.
pub(super) async fn connection_presence_pong(
    id: u64,
    connections: &Arc<RwLock<HashMap<String, ClientConnectionInfo>>>,
    members: &Arc<RwLock<HashMap<String, SwarmMember>>>,
) -> ServerEvent {
    // Resume and disconnect also use these registries. Never hold both locks.
    let connected = connections
        .read()
        .await
        .values()
        .map(|info| info.session_id.clone())
        .collect::<Vec<_>>();
    let user_connected_session_ids = connected_user_ids(connected, &*members.read().await);
    ServerEvent::Pong {
        id,
        native_ssh_protocol: Some(1),
        capabilities: vec![
            "session_tools".into(),
            // `split` accepts `consult: true`, which stores the flag on the
            // child before its id is answered. A client that needs a read-only
            // fork checks this first: an older daemon would ignore the field
            // and hand back a fork with the parent's tools.
            "consult_fork_v1".into(),
            "soft_interrupt_ids".into(),
            "runtime_commands".into(),
            "session_connections".into(),
            super::reload_when_idle::CAPABILITY.into(),
            "turn_retry_v1".into(),
            // The daemon answers the stable API's durable runtime requests
            // (`get_runtime_state`, `apply_control`, `get_control_receipt`).
            // The bridge checks this before forwarding: an older daemon would
            // answer an unknown request with an uncorrelated error frame, so a
            // forwarding bridge would wait for a reply that never arrives.
            "durable_runtime_api".into(),
            // The daemon answers the API's cancellable-work requests
            // (`cancel_turn`, `cancel_tool_call`, `cancel_background_terminal`,
            // `list_background_work`). The bridge advertises the matching API
            // capability only when this is present, because the work is done
            // here and not in the bridge.
            "cancellable_work_api".into(),
            "a2ui_v1".into(),
            // The daemon answers `get_effective_settings` from its own loaded
            // config, its own environment and its own launch record. The bridge
            // forwards the request only when this is present: an older daemon
            // would answer an unknown request with an uncorrelated error frame,
            // so a forwarding bridge would wait out the client's timeout.
            "effective_settings_api".into(),
            // The daemon answers `split_at`, forking a session from a recorded
            // message boundary. The bridge advertises the matching API
            // capability only when this is present: an older daemon answers the
            // unknown request with an uncorrelated error frame.
            "session_fork_at_api".into(),
            "background_output_v1".into(),
            "live_todo_v1".into(),
            // The daemon owns the package catalog: it validates the catalog and
            // the inbox at startup, serializes management operations with the
            // inbox pass, and answers only after the resulting generation is
            // published. The bridge forwards `package_control` only when this is
            // present, and a management CLI treats its absence as "this daemon
            // predates package management" instead of mutating offline behind
            // its back.
            "package_control".into(),
        ],
        user_connected_session_ids: Some(user_connected_session_ids),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(id: &str, headless: bool) -> SwarmMember {
        let now = std::time::Instant::now();
        SwarmMember {
            session_id: id.into(),
            event_tx: tokio::sync::mpsc::unbounded_channel().0,
            event_txs: HashMap::new(),
            working_dir: None,
            swarm_id: None,
            swarm_enabled: false,
            status: "ready".into(),
            detail: None,
            friendly_name: None,
            report_back_to_session_id: None,
            latest_completion_report: None,
            role: "agent".into(),
            joined_at: now,
            last_status_change: now,
            is_headless: headless,
            output_tail: None,
            todo_progress: None,
            todo_items: Vec::new(),
            runtime: crate::protocol::SwarmMemberRuntime::default(),
            task_label: None,
        }
    }

    #[test]
    fn headless_and_loaded_agents_are_not_user_connections() {
        let members = HashMap::from([
            ("headless".into(), member("headless", true)),
            ("loaded-history".into(), member("loaded-history", false)),
            ("idle-user".into(), member("idle-user", false)),
        ]);
        assert_eq!(
            connected_user_ids(["headless", "idle-user"].map(str::to_string), &members),
            vec!["idle-user"]
        );
        assert!(connected_user_ids(Vec::new(), &members).is_empty());
    }

    #[test]
    fn connections_are_deduplicated_and_empty_connections_are_not_users() {
        assert_eq!(
            connected_user_ids(["ram", "", "ram", "idle"].map(str::to_string), &HashMap::new()),
            vec!["idle", "ram"]
        );
        assert!(connected_user_ids(Vec::new(), &HashMap::new()).is_empty());
    }
}
