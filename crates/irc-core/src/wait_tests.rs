//! Wait-path tests: parking, release conditions, filters, and cleanup.

use crate::harness_tests::{Harness, describe, from_peer, harness, never};
use crate::message::{IrcLimits, WaitOutcome};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[tokio::test]
async fn mutual_wait_returns_unanswerable() {
    let h = two_way().await;
    // Both sides owe each other, so the side that parks second must be released.
    let parked = tokio::spawn({
        let bus = Arc::clone(&h.bus);
        async move { bus.wait("b", from_peer("a"), Duration::from_millis(200), never()).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let started = Instant::now();
    let outcome = h.bus.wait("a", from_peer("b"), Duration::from_secs(2), never()).await;
    assert!(
        matches!(outcome, WaitOutcome::Unanswerable(_)),
        "the side that arrives second must be released instead of parking: got {}",
        describe(&outcome)
    );
    assert!(started.elapsed() < Duration::from_secs(1), "settling must be immediate");
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), parked)
            .await
            .expect("the owed side settles on its own deadline")
            .expect("wait task"),
        WaitOutcome::Timeout
    ));
    assert_eq!(h.bus.stats().waiters_live, 0);
}

/// Two peers that traded direct messages, so only the later sender still owes a reply.
async fn two_way() -> Harness {
    let h = harness(IrcLimits::default())
        .add("a")
        .add("b")
        .responder("a", true)
        .responder("b", true);
    h.send("a", "b", "from a").await.expect("a to b");
    h.send_progress("b", "a", "working on it").await.expect("b progress");
    assert_eq!(h.bus.unanswered_sends("a").len(), 1);
    assert_eq!(h.bus.unanswered_sends("b").len(), 1);
    assert_eq!(h.bus.unread_count("a"), 0, "a promise is delivered, not buffered");
    h
}
