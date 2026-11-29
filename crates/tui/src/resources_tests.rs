use std::time::{Duration, Instant};

use horon_agent_sdk::api::ToolProcessUsage;

use super::{POLL_INTERVAL, ResourceState, segment_text};

fn row(kind: &str, cpu: Option<f64>, memory: Option<f64>) -> ToolProcessUsage {
    ToolProcessUsage {
        kind: kind.to_string(),
        label: format!("{kind} label"),
        pid: 1,
        process_count: 1,
        cpu_percent: cpu,
        memory_bytes: 1024,
        memory_percent: memory,
    }
}

#[test]
fn resources_segment_names_the_busiest_three_tools_cpu_first() {
    let rows = [
        row("bash", Some(31.2), Some(4.1)),
        row("eval", Some(1.8), Some(0.6)),
        row("mcp", Some(0.1), Some(0.3)),
        row("background", Some(0.4), Some(0.9)),
    ];
    assert_eq!(segment_text(&rows), "bash 31%/4% · eval 2%/1% · bg 0%/1%");
}

#[test]
fn resources_segment_sums_the_processes_of_one_tool() {
    let rows = [row("bash", Some(10.0), Some(1.0)), row("bash", Some(5.4), Some(2.0))];
    assert_eq!(segment_text(&rows), "bash 15%/3%");
}

#[test]
fn resources_segment_marks_an_unmeasured_share_and_is_empty_without_processes() {
    assert_eq!(segment_text(&[row("eval", None, None)]), "eval ?/?");
    assert_eq!(segment_text(&[]), "");
}

#[test]
fn resources_poll_asks_during_a_turn_every_interval() {
    let mut state = ResourceState::default();
    let start = Instant::now();
    assert!(state.due(Some("s1"), true, true, start));
    // Still waiting for the first answer.
    assert!(!state.due(Some("s1"), true, true, start + POLL_INTERVAL));
    assert!(state.answered("s1", Some(&[row("bash", Some(50.0), Some(2.0))])));
    assert_eq!(state.text(), Some("bash 50%/2%"));
    assert!(!state.due(Some("s1"), true, true, start + Duration::from_millis(500)));
    assert!(state.due(Some("s1"), true, true, start + POLL_INTERVAL));
}

#[test]
fn resources_poll_keeps_asking_after_the_turn_until_nothing_runs() {
    let mut state = ResourceState::default();
    let start = Instant::now();
    assert!(state.due(Some("s1"), true, true, start));
    state.answered("s1", Some(&[row("background", Some(1.0), Some(1.0))]));
    let later = start + POLL_INTERVAL;
    assert!(
        state.due(Some("s1"), true, false, later),
        "a background job is still listed"
    );
    assert!(state.answered("s1", Some(&[])));
    assert_eq!(state.text(), None);
    assert!(!state.due(Some("s1"), true, false, later + POLL_INTERVAL * 5));
}

#[test]
fn resources_poll_reads_an_idle_session_once_then_costs_nothing() {
    let mut state = ResourceState::default();
    let now = Instant::now();
    assert!(
        !state.due(Some("s1"), false, true, now),
        "segment not on the status line"
    );
    assert!(!state.due(None, true, true, now), "no session attached");
    assert!(
        state.due(Some("s1"), true, false, now),
        "the first sight of a session reads it once"
    );
    state.answered("s1", Some(&[]));
    assert!(
        !state.due(Some("s1"), true, false, now + POLL_INTERVAL * 10),
        "idle session with nothing running"
    );
}

#[test]
fn resources_poll_shows_a_job_already_running_when_the_client_attaches() {
    let mut state = ResourceState::default();
    let now = Instant::now();
    assert!(state.due(Some("s1"), true, false, now));
    state.answered("s1", Some(&[row("background", Some(0.0), Some(0.2))]));
    assert_eq!(state.text(), Some("bg 0%/0%"));
    assert!(state.due(Some("s1"), true, false, now + POLL_INTERVAL));
}

#[test]
fn resources_poll_stops_for_a_daemon_that_refuses_the_command() {
    let mut state = ResourceState::default();
    let start = Instant::now();
    assert!(state.due(Some("s1"), true, true, start));
    state.answered("s1", None);
    assert!(!state.due(Some("s1"), true, true, start + POLL_INTERVAL * 10));
    // Another session asks again.
    assert!(state.due(Some("s2"), true, true, start + POLL_INTERVAL * 10));
}

#[test]
fn resources_poll_ignores_an_answer_for_another_session_and_retries_a_lost_one() {
    let mut state = ResourceState::default();
    let start = Instant::now();
    assert!(state.due(Some("s1"), true, true, start));
    assert!(!state.answered("s0", Some(&[row("bash", Some(1.0), Some(1.0))])));
    assert_eq!(state.text(), None);
    assert!(state.due(Some("s1"), true, true, start + Duration::from_secs(11)));
}
