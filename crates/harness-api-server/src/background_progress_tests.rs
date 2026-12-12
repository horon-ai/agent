use super::*;

fn parse(message: &str) -> BackgroundProgress {
    parse_background_notification(message).expect("a background notification")
}

#[test]
fn progress_tick_carries_task_label_and_percent() {
    let progress =
        parse("**Background task progress** `224715dw29` · `bash`\n\n[#####-----] 50% · Running tests (reported)");
    assert_eq!(progress.task_id, "224715dw29");
    assert_eq!(progress.label, "bash");
    assert_eq!(progress.percent, Some(50.0));
    assert_eq!(progress.summary, "50% · Running tests");
    assert!(!progress.done);
}

#[test]
fn a_display_name_wins_over_the_tool_name() {
    let progress =
        parse("**Background task progress** `refresh-model-list` · `Model list refresh` (`catalog`)\n\n40% · probing");
    assert_eq!(progress.label, "Model list refresh");
    assert_eq!(progress.percent, Some(40.0));
}

#[test]
fn indeterminate_progress_has_no_percent_but_still_reports() {
    let progress = parse("**Background task progress** `t1` · `bash`\n\nworking (estimated)");
    assert_eq!(progress.percent, None);
    assert_eq!(progress.summary, "working");
}

#[test]
fn completion_is_reported_as_done() {
    let progress = parse("**Background task** `t1` · `bash` · ✓ completed · 12.5s · exit 0\n\n_No output captured._");
    assert!(progress.done);
    assert_eq!(progress.task_id, "t1");
    assert_eq!(progress.label, "bash");
    assert!(progress.summary.starts_with("✓ completed"));
}

#[test]
fn other_notifications_are_not_progress() {
    assert!(parse_background_notification("**DM from fox** hello").is_none());
    assert!(parse_background_notification("").is_none());
    // A malformed header (no task id) must not invent one.
    assert!(parse_background_notification("**Background task progress** no id here").is_none());
}

#[test]
fn a_percent_over_a_hundred_is_clamped() {
    let progress = parse("**Background task progress** `t1` · `bash`\n\n420% · overshoot");
    assert_eq!(progress.percent, Some(100.0));
}

fn task_progress(message: &str) -> BackgroundProgress {
    let event = horon_agent_base::bus::BackgroundTaskProgressEvent {
        session_id: "s1".into(),
        task_id: "t1".into(),
        tool_name: "task".into(),
        display_name: Some("task: Scout".into()),
        progress: horon_agent_background_types::BackgroundTaskProgress {
            percent: None,
            current: None,
            total: None,
            unit: None,
            message: Some(message.into()),
            eta_seconds: None,
            kind: horon_agent_background_types::BackgroundTaskProgressKind::Indeterminate,
            source: horon_agent_background_types::BackgroundTaskProgressSource::Reported,
            updated_at: "2026-12-12T00:00:00Z".into(),
        },
    };
    let rendered = horon_agent_base::message::format_background_task_progress_markdown(&event);
    parse(&rendered)
}

fn task_completed(status: horon_agent_background_types::BackgroundTaskStatus, preview: &str) -> BackgroundProgress {
    let rendered = horon_agent_base::message::format_background_task_notification_markdown(
        &horon_agent_base::bus::BackgroundTaskCompleted {
            session_id: "s1".into(),
            task_id: "t1".into(),
            tool_name: "task".into(),
            display_name: Some("task: Scout".into()),
            status,
            exit_code: Some(0),
            duration_secs: 1.2,
            output_preview: preview.into(),
            output_file: std::path::PathBuf::from("/tmp/t1.output"),
            wake: false,
            notify: false,
        },
    );
    parse(&rendered)
}

#[test]
fn a_task_progress_tick_keeps_its_child_label() {
    let progress = task_progress("tool: read");
    assert_eq!(progress.label, "task: Scout");
    assert_eq!(progress.summary, "tool: read");
    assert!(!progress.done);
}

#[test]
fn a_task_completion_carries_the_result_preview() {
    let progress = task_completed(
        horon_agent_background_types::BackgroundTaskStatus::Completed,
        "found two issues",
    );
    assert!(progress.done);
    assert_eq!(progress.label, "task: Scout");
    assert_eq!(progress.summary, "result: found two issues");
}

#[test]
fn a_task_completion_carries_the_failure_reason() {
    let progress = task_completed(
        horon_agent_background_types::BackgroundTaskStatus::Failed,
        "error: could not compile",
    );
    assert_eq!(progress.summary, "failed: error: could not compile");
}

#[test]
fn a_task_completion_without_output_reports_completion() {
    let progress = task_completed(horon_agent_background_types::BackgroundTaskStatus::Completed, "");
    assert_eq!(progress.summary, "completed");
}

#[test]
fn a_superseded_task_completion_reads_as_cancelled() {
    let progress = task_completed(
        horon_agent_background_types::BackgroundTaskStatus::Superseded,
        "the source changed",
    );
    assert_eq!(progress.summary, "cancelled");
}

#[test]
fn an_ordinary_completion_ignores_its_body() {
    let rendered = horon_agent_base::message::format_background_task_notification_markdown(
        &horon_agent_base::bus::BackgroundTaskCompleted {
            session_id: "s1".into(),
            task_id: "t1".into(),
            tool_name: "bash".into(),
            display_name: Some("workspace tests".into()),
            status: horon_agent_background_types::BackgroundTaskStatus::Completed,
            exit_code: Some(0),
            duration_secs: 1.2,
            output_preview: "found two issues".into(),
            output_file: std::path::PathBuf::from("/tmp/t1.output"),
            wake: false,
            notify: false,
        },
    );
    let progress = parse(&rendered);
    assert!(progress.summary.starts_with("✓ completed"));
    assert!(!progress.summary.contains("result:"));
}

/// The contract test: this parser reads prose the daemon writes, so it is
/// checked against the daemon's own formatter rather than against a copy of its
/// output. Without this, a wording change upstream would silently turn every
/// API client's progress bar off, and nothing would fail.
#[test]
fn the_daemons_own_formatter_round_trips() {
    use horon_agent_background_types::{
        BackgroundTaskProgress, BackgroundTaskProgressKind, BackgroundTaskProgressSource,
    };
    use horon_agent_base::bus::BackgroundTaskProgressEvent;

    let event = BackgroundTaskProgressEvent {
        session_id: "s1".into(),
        task_id: "t42".into(),
        tool_name: "bash".into(),
        display_name: Some("workspace tests".into()),
        progress: BackgroundTaskProgress {
            percent: Some(37.0),
            current: Some(37),
            total: Some(100),
            unit: Some("crates".into()),
            message: Some("Running horon-agent-tui tests".into()),
            eta_seconds: Some(90),
            kind: BackgroundTaskProgressKind::Determinate,
            source: BackgroundTaskProgressSource::Reported,
            updated_at: "2026-07-31T21:00:00Z".into(),
        },
    };
    let rendered = horon_agent_base::message::format_background_task_progress_markdown(&event);
    let parsed = parse(&rendered);
    assert_eq!(parsed.task_id, "t42");
    assert_eq!(parsed.label, "workspace tests");
    assert_eq!(parsed.percent, Some(37.0));
    assert!(
        parsed.summary.contains("Running horon-agent-tui tests"),
        "the status line was lost: {rendered}"
    );
    assert!(!parsed.done);

    // And the completion shape, from the same source of truth.
    let done = horon_agent_base::message::format_background_task_notification_markdown(
        &horon_agent_base::bus::BackgroundTaskCompleted {
            session_id: "s1".into(),
            task_id: "t42".into(),
            tool_name: "bash".into(),
            display_name: Some("workspace tests".into()),
            status: horon_agent_background_types::BackgroundTaskStatus::Completed,
            exit_code: Some(0),
            duration_secs: 12.5,
            output_preview: String::new(),
            output_file: std::path::PathBuf::from("/tmp/t42.output"),
            wake: false,
            notify: false,
        },
    );
    let parsed = parse(&done);
    assert_eq!(parsed.task_id, "t42");
    assert!(parsed.done, "a completion was read as a progress tick");
}
