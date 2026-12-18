use super::*;
fn message(content: &str) -> SoftInterruptMessage {
    SoftInterruptMessage {
        content: content.to_string(),
        images: Vec::new(),
        urgent: false,
        source: SoftInterruptSource::User,
        client_id: None,
        input_id: None,
    }
}

fn contents(queue: &SoftInterruptQueue) -> Vec<String> {
    queue
        .pending_snapshot()
        .into_iter()
        .map(|message| message.content)
        .collect()
}

#[test]
fn restore_returns_in_flight_to_pending() {
    let queue = SoftInterruptQueue::new();
    {
        let mut pending = queue.lock().expect("queue lock");
        pending.push(message("one"));
        pending.push(message("two"));
    }
    queue.transfer_to_in_flight();
    queue.lock().expect("queue lock").push(message("three"));

    assert_eq!(queue.restore(), 2);

    assert_eq!(queue.in_flight_len(), 0, "nothing is left staged");
    assert_eq!(
        contents(&queue),
        vec!["one", "two", "three"],
        "restored messages go back in front, in their original order"
    );
    assert_eq!(queue.restore(), 0, "a second restore has nothing to move");
}

#[test]
fn queue_high_water_increases_under_a_burst() {
    // The counters are process-wide, so this test resets and then reads a
    // delta rather than an absolute value: another test may push concurrently.
    horon_agent_perf_counters::reset();
    let queue = SoftInterruptQueue::new();

    queue.observe();
    let baseline = horon_agent_perf_counters::snapshot();
    assert_eq!(baseline.queue_depth_high_water, 0, "an empty queue reports no depth");

    for index in 0..64 {
        queue
            .lock()
            .expect("queue lock")
            .push(message(&format!("burst {index}")));
        queue.observe();
    }

    let after = horon_agent_perf_counters::snapshot();
    assert_eq!(
        after.queue_depth_high_water, 64,
        "the burst must raise the high-water mark to the deepest depth reached"
    );
    assert!(
        after.queue_bytes_high_water >= 64 * "burst 0".len() as u64,
        "buffered bytes must cover every queued message, got {}",
        after.queue_bytes_high_water
    );

    queue.transfer_to_in_flight();
    queue.observe();
    let drained = horon_agent_perf_counters::snapshot();
    assert_eq!(
        drained.queue_depth_high_water, 64,
        "moving messages in flight retains them, so the high-water mark holds"
    );

    queue.commit();
    queue.observe();
    let committed = horon_agent_perf_counters::snapshot();
    // The structural gate (scripts/perf/check_structural.py) reads this line and
    // asserts the queue bound, so the numbers it checks are the ones this test
    // just proved rather than a re-measurement.
    println!(
        "STRUCTURAL_PERF section=queue source=agent-runtime burst=64 queue_depth_high_water={} queue_bytes_high_water={} queue_bytes_buffered={}",
        committed.queue_depth_high_water, committed.queue_bytes_high_water, committed.queue_bytes_buffered
    );
    assert_eq!(committed.queue_bytes_buffered, 0, "a committed queue buffers nothing");
    assert_eq!(
        committed.queue_depth_high_water, 64,
        "the high-water mark never decreases"
    );
}
