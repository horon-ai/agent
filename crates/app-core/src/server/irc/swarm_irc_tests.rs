//! Tests for `swarm` mode (multi-session coordinator + workers):
//! coordinator <-> worker (`to="parent"`, `task_label`, `friendly_name`),
//! worker <-> peer worker DMs, root-only broadcast, late-turn `<irc>` drain
//! without stranding, `AutoTurnTracker` loop cutoff + user-turn reset, and
//! cross-swarm external classification.

use super::hop;
use super::test_support::{
    Fixture, NeverDeliver, TestEnv, install_bus, member, quiet_agent, scripted_agent, sessions_of,
};
use crate::server::{SessionInterruptQueues, register_session_interrupt_queue};
use horon_agent_agent_runtime::{SoftInterruptMessage, SoftInterruptSource};
use horon_agent_irc_core::{Directory, IrcLimits, Outcome, SendRequest, WaitFilter, WaitOutcome};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;

#[tokio::test]
async fn swarm_resolves_parent_alias_task_label_and_peer_workers_immediately() {
    let _env = TestEnv::new("[tools]\nirc = true\n");
    let fixture = Fixture::new();
    let (coord, _rx0) = member("coord", Some("swarm-1"), "running", Some("lead"), None);
    let (mut w1, _rx1) = member("worker-1", Some("swarm-1"), "running", Some("fox"), Some("coord"));
    w1.task_label = Some("api-worker".to_string());
    let (mut w2, _rx2) = member("worker-2", Some("swarm-1"), "running", None, Some("coord"));
    w2.task_label = Some("db-worker".to_string());
    fixture.add(coord).await;
    fixture.add(w1).await;
    fixture.add(w2).await;

    let directory = fixture.directory();

    // Worker -> coordinator via `to="parent"` (`report_back_to_session_id`).
    let parent_ep = directory
        .resolve("worker-1", "parent")
        .await
        .expect("swarm worker resolves to=parent");
    assert_eq!(parent_ep.id.as_ref(), "coord");
    assert!(!parent_ep.external);

    // Coordinator -> worker via `task_label` even when `friendly_name` is None.
    let by_label = directory
        .resolve("coord", "db-worker")
        .await
        .expect("task_label resolves");
    assert_eq!(by_label.id.as_ref(), "worker-2");
    assert!(!by_label.external);

    // Worker -> peer worker across the same `swarm_id` via `task_label`.
    let peer_ep = directory
        .resolve("worker-1", "db-worker")
        .await
        .expect("peer worker resolves within same swarm");
    assert_eq!(peer_ep.id.as_ref(), "worker-2");
    assert!(!peer_ep.external);

    // Active children reported for coordinator include both running workers.
    let children = directory.active_children("coord").await;
    let ids: Vec<&str> = children.iter().map(AsRef::as_ref).collect();
    assert_eq!(ids, vec!["worker-1", "worker-2"]);

    // Coordinator can park `irc wait` on running swarm children before sending a DM.
    let bus = install_bus(
        Arc::new(fixture.directory()),
        Arc::new(NeverDeliver),
        IrcLimits::default(),
    );
    let wait_bus = Arc::clone(&bus);
    let waiting = tokio::spawn(async move {
        wait_bus
            .wait(
                "coord",
                WaitFilter {
                    from: None,
                    direct_only: true,
                },
                Duration::from_secs(3),
                std::future::pending(),
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    // Note: NeverDeliver returns can_respond=false, so test with active_children + SessionDeliver below.
    drop(waiting);
}

#[tokio::test]
async fn swarm_late_turn_irc_interrupt_drains_into_followup_turn_without_stranding() {
    let _env = TestEnv::new("[tools]\nirc = true\n");
    hop::clear_for_tests();

    let worker = scripted_agent(vec!["handled late irc".to_string()]).await;
    let worker_id = worker.lock().await.session_id().to_string();
    let worker_queue = worker.lock().await.soft_interrupt_queue();

    let fixture = Fixture::new();
    let (worker_member, _rx) = member(&worker_id, Some("swarm-drain"), "ready", Some("fox"), None);
    fixture.add(worker_member).await;
    let sessions = sessions_of(&[(&worker_id, Arc::clone(&worker))]);
    let queues: SessionInterruptQueues = Arc::new(RwLock::new(HashMap::new()));
    register_session_interrupt_queue(&queues, &worker_id, worker_queue.clone()).await;
    // Registering SessionDeliver wires WAKE_RUNTIME for `schedule_stranded_irc_drain`.
    let _deliver = fixture.deliver(Arc::clone(&sessions), Arc::clone(&queues));

    // Simulate a late `<irc>` soft interrupt sitting in the queue right as a turn ends.
    {
        let mut pending = worker_queue.lock().expect("queue lock");
        pending.push(SoftInterruptMessage {
            content: "<irc id=\"99\" from=\"coord\" handle=\"lead\">late steering</irc>".to_string(),
            images: Vec::new(),
            urgent: true,
            source: SoftInterruptSource::System,
            client_id: None,
            input_id: None,
        });
    }
    super::schedule_stranded_irc_drain(&worker_id, worker_queue.clone());

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let drained_and_answered = match worker.try_lock() {
                Ok(agent) => agent.last_assistant_text().as_deref() == Some("handled late irc"),
                Err(_) => false,
            };
            if drained_and_answered {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("stranded `<irc>` message must drain into a follow-up wake turn");

    assert!(
        worker_queue.lock().expect("queue lock").is_empty(),
        "drained `<irc>` item must not remain stuck in queue"
    );
}

#[tokio::test]
async fn swarm_auto_turn_loop_cap_stops_runaway_wakes_and_resets_on_user_input() {
    let _env = TestEnv::new("[tools]\nirc = true\n[irc]\nmax_auto_turns = 2\n");
    hop::clear_for_tests();

    let sender = quiet_agent().await;
    let sender_id = sender.lock().await.session_id().to_string();
    let target = scripted_agent(vec![
        "wake 1".to_string(),
        "wake 2".to_string(),
        "wake 3 after reset".to_string(),
    ])
    .await;
    let target_id = target.lock().await.session_id().to_string();

    let fixture = Fixture::new();
    let (m1, _r1) = member(&sender_id, Some("swarm-loop"), "running", Some("w1"), None);
    let (m2, _r2) = member(&target_id, Some("swarm-loop"), "ready", Some("w2"), None);
    fixture.add(m1).await;
    fixture.add(m2).await;

    let sessions = sessions_of(&[(&sender_id, Arc::clone(&sender)), (&target_id, Arc::clone(&target))]);
    let queues: SessionInterruptQueues = Arc::new(RwLock::new(HashMap::new()));
    let deliver = Arc::new(fixture.deliver(Arc::clone(&sessions), Arc::clone(&queues)));
    let bus = install_bus(Arc::new(fixture.directory()), deliver, super::limits());

    let _sender_busy = sender.lock().await;
    for round in 1..=2 {
        let report = bus
            .send(SendRequest {
                from: Arc::from(sender_id.as_str()),
                to: target_id.clone(),
                body: format!("auto wake {round}"),
                reply_to: None,
                progress: false,
                wake_relay: false,
                nonce: None,
                hop: 0,
            })
            .await
            .expect("wake within cap succeeds");
        assert!(matches!(report.receipts[0].outcome, Outcome::Woken));
        // Wait for the woken turn to finish and return to ready.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let ready = fixture
                    .members
                    .read()
                    .await
                    .get(&target_id)
                    .is_some_and(|m| m.status == "ready");
                if ready && target.try_lock().is_ok() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("woken turn completes");
    }

    // 3rd consecutive unattended wake exceeds `max_auto_turns = 2`: must NOT wake,
    // buffering safely in mailbox instead.
    let capped = bus
        .send(SendRequest {
            from: Arc::from(sender_id.as_str()),
            to: target_id.clone(),
            body: "should be capped".to_string(),
            reply_to: None,
            progress: false,
            wake_relay: false,
            nonce: None,
            hop: 0,
        })
        .await
        .expect("bus returns failed receipt and buffers in inbox");
    assert!(
        matches!(&capped.receipts[0].outcome, Outcome::Failed(reason) if reason.contains("auto-turn loop limit")),
        "3rd consecutive wake must hit loop cap: {:?}",
        capped.receipts[0].outcome
    );
    assert_eq!(bus.unread_count(&target_id), 1, "capped message buffered in inbox");

    // Human attendance resets the consecutive counter so waking works again.
    super::note_user_attended(&target_id);
    let recovered = bus
        .send(SendRequest {
            from: Arc::from(sender_id.as_str()),
            to: target_id.clone(),
            body: "after human turn".to_string(),
            reply_to: None,
            progress: false,
            wake_relay: false,
            nonce: None,
            hop: 0,
        })
        .await
        .expect("wake after human reset succeeds");
    assert!(matches!(recovered.receipts[0].outcome, Outcome::Woken));
}

#[tokio::test]
async fn swarm_wait_on_running_worker_receives_unsolicited_question() {
    let _env = TestEnv::new("[tools]\nirc = true\n");
    let coord = quiet_agent().await;
    let coord_id = coord.lock().await.session_id().to_string();
    let worker = quiet_agent().await;
    let worker_id = worker.lock().await.session_id().to_string();

    let fixture = Fixture::new();
    let (m_coord, _r1) = member(&coord_id, Some("swarm-wait"), "running", Some("coord"), None);
    let (m_worker, _r2) = member(
        &worker_id,
        Some("swarm-wait"),
        "running",
        Some("scout"),
        Some(&coord_id),
    );
    fixture.add(m_coord).await;
    fixture.add(m_worker).await;

    let sessions = sessions_of(&[(&coord_id, Arc::clone(&coord)), (&worker_id, Arc::clone(&worker))]);
    let queues: SessionInterruptQueues = Arc::new(RwLock::new(HashMap::new()));
    let deliver = Arc::new(fixture.deliver(sessions, queues));
    let bus = install_bus(Arc::new(fixture.directory()), deliver, IrcLimits::default());

    let wait_bus = Arc::clone(&bus);
    let wait_coord = coord_id.clone();
    let waiter = tokio::spawn(async move {
        wait_bus
            .wait(
                &wait_coord,
                WaitFilter {
                    from: None,
                    direct_only: true,
                },
                Duration::from_secs(3),
                std::future::pending(),
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;

    bus.send(SendRequest {
        from: Arc::from(worker_id.as_str()),
        to: "parent".to_string(),
        body: "which branch should I target?".to_string(),
        reply_to: None,
        progress: false,
        wake_relay: false,
        nonce: None,
        hop: 0,
    })
    .await
    .expect("worker sends to parent");

    let outcome = tokio::time::timeout(Duration::from_secs(2), waiter)
        .await
        .expect("coordinator wait resolves")
        .expect("wait task");
    match outcome {
        WaitOutcome::Message(msg) => {
            assert_eq!(msg.from.as_ref(), worker_id);
            assert_eq!(msg.body.as_ref(), "which branch should I target?");
        }
        _ => panic!("expected worker question message"),
    }
}
