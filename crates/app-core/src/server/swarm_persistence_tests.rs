use super::*;
use std::time::Instant;

struct EnvGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    runtime: Option<std::ffi::OsString>,
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        if let Some(value) = self.runtime.take() {
            crate::env::set_var("HORON_AGENT_RUNTIME_DIR", value);
        } else {
            crate::env::remove_var("HORON_AGENT_RUNTIME_DIR");
        }
    }
}

fn test_env(dir: &tempfile::TempDir) -> EnvGuard {
    let lock = storage::lock_test_env();
    let previous = std::env::var_os("HORON_AGENT_RUNTIME_DIR");
    crate::env::set_var("HORON_AGENT_RUNTIME_DIR", dir.path());
    EnvGuard {
        _lock: lock,
        runtime: previous,
    }
}

#[test]
fn persisted_swarm_state_round_trips_and_marks_running_stale() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let _env = test_env(&dir);

    let mut plans = HashMap::new();
    plans.insert(
        "swarm-alpha".to_string(),
        VersionedPlan {
            items: vec![crate::plan::PlanItem {
                content: "do thing".to_string(),
                status: "running".to_string(),
                priority: "high".to_string(),
                id: "task-1".to_string(),
                subsystem: None,
                file_scope: Vec::new(),
                blocked_by: Vec::new(),
                assigned_to: Some("session-1".to_string()),
            }],
            version: 3,
            participants: ["session-1".to_string(), "session-2".to_string()].into_iter().collect(),
            task_progress: HashMap::from([(
                "task-1".to_string(),
                SwarmTaskProgress {
                    assigned_session_id: Some("session-1".to_string()),
                    assignment_summary: Some("do thing".to_string()),
                    assigned_at_unix_ms: Some(10),
                    started_at_unix_ms: Some(20),
                    last_heartbeat_unix_ms: Some(30),
                    last_detail: Some("tool start: read".to_string()),
                    last_checkpoint_unix_ms: Some(40),
                    checkpoint_summary: Some("tool done: read".to_string()),
                    completed_at_unix_ms: None,
                    stale_since_unix_ms: None,
                    heartbeat_count: Some(2),
                    checkpoint_count: Some(1),
                    no_artifact_requeues: None,
                    dead_assignee_reclaims: None,
                },
            )]),
            mode: "light".to_string(),
            node_meta: HashMap::new(),
        },
    );
    let coordinators = HashMap::from([("swarm-alpha".to_string(), "session-2".to_string())]);
    let (event_tx, _event_rx) = tokio::sync::mpsc::unbounded_channel();
    let members = vec![SwarmMember {
        session_id: "session-1".to_string(),
        event_tx,
        event_txs: HashMap::new(),
        working_dir: Some(PathBuf::from("/tmp/swarm-alpha")),
        swarm_id: Some("swarm-alpha".to_string()),
        swarm_enabled: true,
        status: "running".to_string(),
        detail: Some("writing tests".to_string()),
        friendly_name: Some("fox".to_string()),
        report_back_to_session_id: Some("session-2".to_string()),
        latest_completion_report: None,
        role: "agent".to_string(),
        joined_at: Instant::now(),
        last_status_change: Instant::now(),
        is_headless: true,
        output_tail: None,
        todo_progress: None,
        todo_items: Vec::new(),
        runtime: crate::protocol::SwarmMemberRuntime::default(),
        task_label: None,
    }];

    persist_swarm_state(
        "swarm-alpha",
        plans.get("swarm-alpha"),
        coordinators.get("swarm-alpha").map(String::as_str),
        &members,
    );
    let loaded = load_runtime_state();

    let loaded_plan = loaded.plans.get("swarm-alpha").expect("loaded plan");
    assert_eq!(loaded_plan.version, 3);
    assert_eq!(loaded_plan.items.len(), 1);
    assert_eq!(loaded_plan.items[0].status, "running_stale");
    let progress = loaded_plan.task_progress.get("task-1").expect("task progress");
    assert_eq!(progress.assigned_session_id.as_deref(), Some("session-1"));
    assert_eq!(progress.checkpoint_summary.as_deref(), Some("tool done: read"));
    assert!(progress.stale_since_unix_ms.is_some());
    assert_eq!(loaded.coordinators.get("swarm-alpha"), Some(&"session-2".to_string()));
    let recovered_member = loaded.members.get("session-1").expect("recovered member");
    assert_eq!(recovered_member.role, "agent");
    assert_eq!(recovered_member.report_back_to_session_id.as_deref(), Some("session-2"));
    assert_eq!(recovered_member.status, "crashed");
    assert_eq!(
        recovered_member.detail.as_deref(),
        Some("writing tests (recovered after reload while running)")
    );
    assert_eq!(
        loaded.swarms_by_id.get("swarm-alpha"),
        Some(&HashSet::from(["session-1".to_string()]))
    );
}

/// A persist that captured an older plan must not overwrite a newer durable
/// plan when the calls complete out of order.
///
/// This test parks persist A inside `load_runtime` at `members.read()`
/// (after A has already cloned the v5 plan) behind a held `members.write()`
/// gate, then performs mutator B's work while A is parked: bump the
/// in-memory plan to v6 and run B's persist half (`persist_swarm_state` with
/// the v6 runtime, exactly what B's unblocked `persist_swarm_state_for` does
/// on another worker thread, where its uncontended lock reads resolve
/// without suspending). v6 is then durably on disk. Releasing A regresses
/// the durable snapshot back to v5.
///
/// Post-restart impact: `Server::new` seeds `SwarmState` from
/// `load_runtime_state()` and `recover_headless_sessions_on_startup`
/// (server.rs:584-918) drives recovery from that state, so a regressed
/// snapshot silently restores the older plan: work completed between v5 and
/// v6 flips back to queued/running_stale and newer node_meta artifacts are
/// lost.
///
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn stale_persist_cannot_regress_newer_plan_version() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let _env = test_env(&dir);

    let mut plan = VersionedPlan::new();
    plan.version = 5;
    plan.items = vec![crate::plan::PlanItem {
        content: "task one".to_string(),
        status: "queued".to_string(),
        priority: "medium".to_string(),
        id: "t1".to_string(),
        subsystem: None,
        file_scope: Vec::new(),
        blocked_by: Vec::new(),
        assigned_to: None,
    }];
    let swarm_state = crate::server::SwarmState::new(
        HashMap::new(),
        HashMap::new(),
        HashMap::from([("swarm-race".to_string(), plan)]),
        HashMap::new(),
    );

    // Gate: hold members.write() so persist A parks inside load_runtime at
    // the final members.read(), AFTER it has already cloned the v5 plan
    // under plans.read().
    let gate = swarm_state.members.write().await;

    let a = tokio::spawn({
        let swarm_state = swarm_state.clone();
        async move {
            crate::server::persist_swarm_state_for("swarm-race", &swarm_state).await;
        }
    });
    // Current-thread test runtime: yielding runs A until it parks on the
    // contended members.read().await, past its v5 plan clone.
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }

    // Mutator B: bump the in-memory plan to v6 ...
    let v6_plan = {
        let mut plans = swarm_state.plans.write().await;
        let plan = plans.get_mut("swarm-race").expect("plan");
        plan.version = 6;
        plan.clone()
    };
    // ... and B's persist half runs to completion while A is parked. In
    // production this is B's own persist_swarm_state_for on another worker
    // thread: nothing gates B on A (there is no per-swarm persist lock), so
    // B's load_runtime observes v6 and its synchronous persist_swarm_state
    // lands v6 on disk before A's task is polled again.
    persist_swarm_state("swarm-race", Some(&v6_plan), None, &[]);
    assert_eq!(
        load_runtime_state()
            .plans
            .get("swarm-race")
            .expect("v6 snapshot")
            .version,
        6,
        "v6 must be durably on disk before A resumes"
    );

    // Release A: it resumes with its stale v5 runtime snapshot. The durable
    // version guard must reject that write.
    drop(gate);
    a.await.expect("persist task");

    let primary = storage::read_json::<PersistedSwarmState>(&state_path("swarm-race")).expect("primary snapshot");
    assert_eq!(
        primary.plan.expect("plan").version,
        6,
        "a stale persist must not regress the durable plan version"
    );
}
