use super::*;
use crate::server::SwarmMember;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{RwLock, mpsc};

fn member(session_id: &str, status: &str) -> SwarmMember {
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    SwarmMember {
        session_id: session_id.to_string(),
        event_tx,
        event_txs: HashMap::new(),
        working_dir: None,
        swarm_id: None,
        swarm_enabled: false,
        status: status.to_string(),
        detail: None,
        task_label: None,
        friendly_name: None,
        report_back_to_session_id: None,
        latest_completion_report: None,
        role: "agent".to_string(),
        joined_at: Instant::now(),
        last_status_change: Instant::now(),
        is_headless: false,
        output_tail: None,
        todo_progress: None,
        todo_items: Vec::new(),
        runtime: crate::protocol::SwarmMemberRuntime::default(),
    }
}

fn members(entries: &[(&str, &str)]) -> Members {
    Arc::new(RwLock::new(
        entries
            .iter()
            .map(|(id, status)| (id.to_string(), member(id, status)))
            .collect(),
    ))
}

async fn set_status(members: &Members, session_id: &str, status: &str) {
    if let Some(member) = members.write().await.get_mut(session_id) {
        member.status = status.to_string();
    }
}

const SETTLE: Duration = Duration::from_millis(60);
const POLL: Duration = Duration::from_millis(10);

#[tokio::test]
async fn reload_when_idle_waits_for_the_running_turn_to_end() {
    let table = members(&[("a", "running"), ("b", "ready")]);
    let waiter = {
        let table = Arc::clone(&table);
        tokio::spawn(async move { wait_until_idle(&table, SETTLE, POLL, Duration::from_secs(10)).await })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!waiter.is_finished(), "a running turn must hold the reload back");
    set_status(&table, "a", "ready").await;
    let idle = tokio::time::timeout(Duration::from_secs(5), waiter)
        .await
        .expect("the wait ends once the turn finished")
        .expect("waiter task");
    assert!(idle);
}

/// A queued message starts its turn right after the previous one ends; a
/// reload in that gap would interrupt the next turn, so a short idle blip does
/// not count.
#[tokio::test]
async fn reload_when_idle_ignores_an_idle_gap_shorter_than_the_settle_window() {
    let table = members(&[("a", "running")]);
    let waiter = {
        let table = Arc::clone(&table);
        tokio::spawn(
            async move { wait_until_idle(&table, Duration::from_millis(300), POLL, Duration::from_secs(10)).await },
        )
    };
    set_status(&table, "a", "ready").await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    set_status(&table, "a", "running").await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        !waiter.is_finished(),
        "the turn that followed the gap must still hold the reload"
    );
    set_status(&table, "a", "ready").await;
    assert!(waiter.await.expect("waiter task"));
}

#[tokio::test]
async fn reload_when_idle_gives_up_after_the_longest_wait() {
    let table = members(&[("a", "running")]);
    assert!(!wait_until_idle(&table, SETTLE, POLL, Duration::from_millis(80)).await);
}

/// With nothing running, the caller reloads at once and the requester hears
/// nothing from the deferral.
#[tokio::test]
async fn reload_when_idle_does_not_defer_an_idle_daemon() {
    let table = members(&[("a", "ready")]);
    let (tx, mut rx) = mpsc::unbounded_channel();
    assert!(!defer_if_busy(1, &table, &tx).await);
    assert!(rx.try_recv().is_err());
}
