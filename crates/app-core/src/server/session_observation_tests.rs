//! Tests for the source-ordered snapshot boundary.
//!
//! The named filter is `snapshot_marker`: every test here proves one half of the
//! contract — a change recorded before the capture is inside the returned view,
//! and a change recorded after it is strictly newer than the returned `seq`.

use super::*;
use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};

fn message(role: &str, content: impl Into<String>) -> HistoryMessage {
    HistoryMessage {
        turn_start: false,
        message_id: None,
        response_stats: None,
        role: role.to_string(),
        content: content.into(),
        tool_calls: None,
        tool_data: None,
        verdict: None,
        is_error: None,
    }
}

fn fresh(session_id: &str) -> Arc<SessionObservation> {
    forget_session(session_id);
    observation_for(session_id)
}

#[test]
fn snapshot_marker_every_record_is_inside_the_tail_or_after_the_boundary() {
    let session = "snapshot-marker-never-lost";
    let observation = fresh(session);
    let writers = 3usize;
    let per_writer = 50usize;
    let half = per_writer / 2;
    let total = writers * per_writer;
    let appended = Arc::new(AtomicUsize::new(0));
    let start_barrier = Arc::new(Barrier::new(writers + 1));
    let mid_barrier = Arc::new(Barrier::new(writers + 1));
    let mut handles = Vec::new();
    for writer in 0..writers {
        let observation = Arc::clone(&observation);
        let start_barrier = Arc::clone(&start_barrier);
        let mid_barrier = Arc::clone(&mid_barrier);
        let appended = Arc::clone(&appended);
        handles.push(std::thread::spawn(move || {
            start_barrier.wait();
            for index in 0..half {
                observation.append_message(message("user", format!("w{writer}-{index}")));
                appended.fetch_add(1, Ordering::SeqCst);
            }
            mid_barrier.wait();
            for index in half..per_writer {
                observation.append_message(message("user", format!("w{writer}-{index}")));
                appended.fetch_add(1, Ordering::SeqCst);
            }
        }));
    }

    let check_snapshot = || {
        let view = observation.take_snapshot(&SnapshotRequest {
            tail: Some(MAX_TAIL),
            max_bytes: Some(MAX_MAX_BYTES),
            ..Default::default()
        });
        // Every append advances the observed sequence by exactly one, so the
        // boundary's sequence *is* the number of records at or before it.
        // Anything the reader has not recorded yet is therefore strictly after
        // the boundary, and nothing can fall between the two sets.
        assert_eq!(
            view.state.message_count,
            usize::try_from(view.seq).expect("a record count fits usize"),
            "every record at or before the boundary is inside the snapshot"
        );
        assert_eq!(
            view.messages.len(),
            view.state.message_count.min(MAX_TAIL as usize),
            "the returned tail is the newest part of exactly those records"
        );
        view.state.message_count
    };

    start_barrier.wait();
    let mut snapshots = 0usize;
    let halfway = writers * half;
    while appended.load(Ordering::SeqCst) < halfway {
        check_snapshot();
        snapshots += 1;
        std::thread::yield_now();
    }
    // Guarantee at least one mid-flight snapshot before releasing writers for the second half.
    assert!(check_snapshot() <= halfway);
    snapshots += 1;
    mid_barrier.wait();
    while appended.load(Ordering::SeqCst) < total {
        check_snapshot();
        snapshots += 1;
        std::thread::yield_now();
    }
    for handle in handles {
        handle.join().expect("writer thread");
    }
    assert!(snapshots > 0, "at least one snapshot was taken while appends ran");
    let last = observation.take_snapshot(&SnapshotRequest {
        tail: Some(MAX_TAIL),
        ..Default::default()
    });
    assert_eq!(
        last.state.message_count, total,
        "the final snapshot contains every record exactly once"
    );
    assert_eq!(usize::try_from(last.seq).expect("fits"), total);
}
