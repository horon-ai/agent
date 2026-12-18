use super::*;
use anyhow::{Result, anyhow};

#[test]
fn handle_reload_queues_signal_for_the_requesting_session() -> Result<()> {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::TempDir::new().map_err(|e| anyhow!(e))?;
    let prev_runtime = std::env::var_os("HORON_AGENT_RUNTIME_DIR");
    crate::env::set_var("HORON_AGENT_RUNTIME_DIR", temp.path());

    let rt = tokio::runtime::Runtime::new().map_err(|e| anyhow!(e))?;
    rt.block_on(async {
        let mut rx = crate::server::subscribe_reload_signal_for_tests();
        let provider: Arc<dyn Provider> = Arc::new(MockProvider);
        let registry = Registry::new(provider.clone()).await;
        let agent = build_test_agent(provider, registry, Vec::new());
        let agent = Arc::new(Mutex::new(agent));
        let (tx, mut events) = mpsc::unbounded_channel::<ServerEvent>();
        let (peer_tx, mut peer_events) = mpsc::unbounded_channel::<ServerEvent>();
        let now = Instant::now();
        let swarm_members = Arc::new(RwLock::new(HashMap::from([
            (
                "session_test_reload".to_string(),
                SwarmMember {
                    session_id: "session_test_reload".to_string(),
                    event_tx: tx.clone(),
                    event_txs: HashMap::from([("conn-trigger".to_string(), tx.clone())]),
                    working_dir: None,
                    swarm_id: None,
                    swarm_enabled: false,
                    status: "ready".to_string(),
                    detail: None,
                    task_label: None,
                    friendly_name: Some("trigger".to_string()),
                    report_back_to_session_id: None,
                    latest_completion_report: None,
                    role: "agent".to_string(),
                    joined_at: now,
                    last_status_change: now,
                    is_headless: false,
                    output_tail: None,
                    todo_progress: None,
                    todo_items: Vec::new(),
                    runtime: crate::protocol::SwarmMemberRuntime::default(),
                },
            ),
            (
                "session_peer".to_string(),
                SwarmMember {
                    session_id: "session_peer".to_string(),
                    event_tx: peer_tx.clone(),
                    event_txs: HashMap::from([("conn-peer".to_string(), peer_tx.clone())]),
                    working_dir: None,
                    swarm_id: None,
                    swarm_enabled: false,
                    status: "ready".to_string(),
                    detail: None,
                    task_label: None,
                    friendly_name: Some("peer".to_string()),
                    report_back_to_session_id: None,
                    latest_completion_report: None,
                    role: "agent".to_string(),
                    joined_at: now,
                    last_status_change: now,
                    is_headless: false,
                    output_tail: None,
                    todo_progress: None,
                    todo_items: Vec::new(),
                    runtime: crate::protocol::SwarmMemberRuntime::default(),
                },
            ),
        ])));

        handle_reload(7, true, false, "session_test_reload", &agent, &swarm_members, &tx).await;

        let reloading = events.recv().await.ok_or_else(|| anyhow!("reloading event"))?;
        assert!(matches!(reloading, ServerEvent::Reloading { .. }));
        let peer_reloading = peer_events
            .recv()
            .await
            .ok_or_else(|| anyhow!("peer reloading event"))?;
        assert!(matches!(peer_reloading, ServerEvent::Reloading { .. }));
        let done = events.recv().await.ok_or_else(|| anyhow!("done event"))?;
        assert!(matches!(done, ServerEvent::Done { id: 7 }));

        tokio::time::timeout(std::time::Duration::from_secs(1), rx.changed())
            .await
            .map_err(|_| anyhow!("reload signal timeout"))?
            .map_err(|e| anyhow!("reload signal should be delivered: {e}"))?;
        let signal = rx
            .borrow_and_update()
            .clone()
            .ok_or_else(|| anyhow!("reload signal payload should exist"))?;
        assert_eq!(signal.triggering_session.as_deref(), Some("session_test_reload"));
        assert_eq!(signal.hash, horon_agent_build_meta::git_hash());

        let state = crate::server::recent_reload_state(std::time::Duration::from_secs(5))
            .ok_or_else(|| anyhow!("reload state should exist"))?;
        assert_eq!(state.phase, crate::server::ReloadPhase::Starting);
        Ok::<_, anyhow::Error>(())
    })?;

    crate::server::clear_reload_marker();
    if let Some(prev_runtime) = prev_runtime {
        crate::env::set_var("HORON_AGENT_RUNTIME_DIR", prev_runtime);
    } else {
        crate::env::remove_var("HORON_AGENT_RUNTIME_DIR");
    }
    Ok(())
}
