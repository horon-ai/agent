//! Send-path tests: sequencing, lane delivery, buffering, and allocations.

use crate::harness_tests::{Mode, direct, harness, never};
use crate::message::{IrcError, IrcLimits, WaitOutcome};
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn send_orders_same_millisecond_messages_by_seq() {
    let h = harness(IrcLimits::default()).add("a").add("b").mode("b", Mode::Errored);
    for index in 0..5 {
        let body = format!("step-{index}");
        let report = h.send("a", "b", &body).await.expect("send must be accepted");
        assert_eq!(report.delivered(), 0);
    }
    let drained = h.bus.drain("b", None);
    assert_eq!(drained.len(), 5);
    let seqs: Vec<u64> = drained.iter().map(|message| message.seq).collect();
    let mut sorted = seqs.clone();
    sorted.sort_unstable();
    assert_eq!(seqs, sorted, "mailbox order must follow seq");
    for window in seqs.windows(2) {
        assert!(window[0] < window[1], "seq must strictly increase within a sender");
    }
    assert!(
        drained.windows(2).all(|pair| pair[0].id != pair[1].id),
        "each send takes its own message id"
    );
    let bodies: Vec<&str> = drained.iter().map(|message| message.body.as_ref()).collect();
    assert_eq!(bodies, ["step-0", "step-1", "step-2", "step-3", "step-4"]);
}

#[tokio::test]
async fn waiter_receives_before_delivery_and_mailbox_stays_empty() {
    let h = harness(IrcLimits::default()).add("a").add("b").responder("a", true);
    h.send("b", "a", "ask").await.expect("seed send");
    h.clear_calls();
    let waiting = tokio::spawn({
        let bus = Arc::clone(&h.bus);
        async move { bus.wait("b", direct(), Duration::from_secs(5), never()).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    h.send("a", "b", "reply").await.expect("delivery send");
    let outcome = tokio::time::timeout(Duration::from_secs(2), waiting)
        .await
        .expect("wait must resolve")
        .expect("wait task must not panic");
    match outcome {
        WaitOutcome::Message(message) => assert_eq!(message.body.as_ref(), "reply"),
        _ => panic!("waiter must receive the message directly"),
    }
    assert_eq!(h.bus.unread_count("b"), 0, "an injected message must not also buffer");
    assert!(h.calls().is_empty(), "a parked waiter must win over delivery");
}

#[tokio::test]
async fn mailbox_drops_oldest_beyond_cap() {
    let limits = IrcLimits {
        mailbox_cap: 3,
        ..IrcLimits::default()
    };
    let h = harness(limits).add("a").add("b").mode("b", Mode::Errored);
    for index in 0..5 {
        h.send("a", "b", &format!("m{index}")).await.expect("send");
    }
    assert_eq!(h.bus.unread_count("b"), 3);
    let stats = h.bus.stats();
    assert_eq!(stats.mailbox_dropped, 2);
    assert_eq!(stats.mailbox_high_water, 3);
    let remaining: Vec<String> = h.bus.drain("b", None).into_iter().map(|m| m.body.to_string()).collect();
    assert_eq!(remaining, ["m2", "m3", "m4"], "the oldest messages are dropped first");
}

fn expect_error<T, F>(result: Result<T, IrcError>, accepts: F)
where
    F: FnOnce(&IrcError) -> bool,
{
    match result {
        Err(error) if accepts(&error) => {}
        Err(other) => panic!("unexpected error: {other}"),
        Ok(_) => panic!("expected an error"),
    }
}

#[tokio::test]
async fn hop_limit_stops_auto_turn_loop() {
    let limits = IrcLimits {
        max_auto_turns: 3,
        ..IrcLimits::default()
    };
    let h = harness(limits).add("a").add("b");
    let ok = h
        .bus
        .send(crate::SendRequest {
            from: Arc::from("a"),
            to: "b".to_string(),
            body: "hop 3 allowed".to_string(),
            reply_to: None,
            progress: false,
            wake_relay: false,
            nonce: None,
            hop: 3,
        })
        .await;
    assert!(ok.is_ok());

    let blocked = h
        .bus
        .send(crate::SendRequest {
            from: Arc::from("a"),
            to: "b".to_string(),
            body: "hop 4 blocked".to_string(),
            reply_to: None,
            progress: false,
            wake_relay: false,
            nonce: None,
            hop: 4,
        })
        .await;
    expect_error(blocked, |error| {
        matches!(
            error,
            IrcError::LoopLimitReached {
                hop: 4,
                max_hops: 3,
                ..
            }
        )
    });
    assert_eq!(h.bus.stats().loop_blocked, 1);
}
