//! Tests for `swarm` mode (multi-session coordinator + workers):
//! coordinator <-> worker (`to="parent"`, `task_label`, `friendly_name`),
//! worker <-> peer worker DMs, root-only broadcast, late-turn `<irc>` drain
//! without stranding, `AutoTurnTracker` loop cutoff + user-turn reset, and
//! cross-swarm external classification.

use super::hop;
use super::test_support::{Fixture, TestEnv, install_bus, member, quiet_agent, scripted_agent, sessions_of};
use crate::server::SessionInterruptQueues;
use horon_agent_irc_core::{Outcome, SendRequest};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;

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
