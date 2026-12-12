//! What the subagent panel promises: task children only, one row per child
//! updated in place, results kept after the child finishes, and a bounded,
//! width-safe tree that resets with the session.

use horon_agent_sdk::api::ApiEvent;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use unicode_width::UnicodeWidthStr;

use super::*;

fn observe(panel: &mut Subagents, id: &str, name: &str, summary: &str, done: bool) {
    panel.observe("s1", id, &format!("task: {name}"), summary, done);
}

fn shown(panel: &Subagents, width: u16) -> Vec<String> {
    let theme = Theme::default();
    panel
        .lines(panel.height(8), width, &theme, Symbols::default())
        .map(|line| line.spans.iter().map(|span| span.content.as_ref()).collect::<String>())
        .collect()
}

#[test]
fn ordinary_background_work_is_not_a_subagent() {
    let mut panel = Subagents::default();
    panel.observe("s1", "job", "bash", "tool: read", false);
    assert_eq!(panel.height(8), 0, "an ordinary job has no row");

    observe(&mut panel, "t1", "Scout", "queued", false);
    let rows = shown(&panel, 80);
    assert_eq!(rows.len(), 2);
    assert!(rows[0].contains("Subagents"));
    assert!(rows[1].contains("Scout"));
}

#[test]
fn one_task_updates_in_place() {
    let mut panel = Subagents::default();
    for summary in ["queued", "running", "tool: read", "done: read"] {
        observe(&mut panel, "t1", "Scout", summary, false);
    }
    let rows = shown(&panel, 120);
    assert_eq!(rows.len(), 2, "the task must keep one row");
    assert!(rows[1].contains("done: read"));

    observe(&mut panel, "t1", "Scout", "result: found two", false);
    let rows = shown(&panel, 120);
    assert_eq!(rows.len(), 2);
    assert!(rows[1].contains("Scout"));
    assert!(rows[1].contains("result: found two"));
}

#[test]
fn a_result_ends_the_row_without_a_completion() {
    let mut panel = Subagents::default();
    for summary in ["queued", "running", "tool: read", "result: found two"] {
        observe(&mut panel, "t1", "Scout", summary, false);
    }
    assert!(shown(&panel, 120)[1].contains("result: found two"));

    observe(&mut panel, "t1", "Scout", "tool: grep", false);
    let rows = shown(&panel, 120);
    assert!(rows[1].contains("result: found two"));
    assert!(!rows[1].contains("tool: grep"));
}

#[test]
fn an_async_completion_settles_the_same_row() {
    let mut panel = Subagents::default();
    observe(&mut panel, "t1", "Scout", "result: found two", false);
    observe(&mut panel, "t1", "Scout", "completed", true);
    let rows = shown(&panel, 120);
    assert_eq!(rows.len(), 2);
    assert!(rows[1].contains("result: found two"));
}

#[test]
fn a_finished_task_keeps_its_result() {
    let mut panel = Subagents::default();
    observe(&mut panel, "t1", "Scout", "result: fixed the parser", false);
    observe(&mut panel, "t1", "Scout", "result: fixed the parser", true);
    let rows = shown(&panel, 120);
    assert_eq!(rows.len(), 2);
    assert!(rows[1].contains("result: fixed the parser"));
}

#[test]
fn a_failed_task_keeps_its_reason_and_a_cancel_is_not_overwritten() {
    let mut panel = Subagents::default();
    observe(&mut panel, "t1", "Scout", "failed: disk full", false);
    observe(&mut panel, "t1", "Scout", "tool: retry", false);
    observe(&mut panel, "t1", "Scout", "completed", true);
    assert!(shown(&panel, 120)[1].contains("failed: disk full"));

    observe(&mut panel, "t2", "Review", "cancelled", false);
    observe(&mut panel, "t2", "Review", "tool: read", false);
    observe(&mut panel, "t2", "Review", "result: ignored", true);
    let rows = shown(&panel, 120);
    assert!(rows.iter().any(|row| row.contains("cancelled")));
    assert!(!rows.iter().any(|row| row.contains("result: ignored")));
    assert!(!rows.iter().any(|row| row.contains("tool: read")));
}

#[test]
fn a_session_change_clears_the_panel() {
    let mut panel = Subagents::default();
    observe(&mut panel, "t1", "Scout", "tool: read", false);
    panel.observe("s2", "t1", "task: Review", "queued", false);
    let rows = shown(&panel, 80);
    assert!(!rows.iter().any(|row| row.contains("Scout")));
    assert!(rows.iter().any(|row| row.contains("Review")));
}

#[test]
fn duplicate_ticks_do_not_duplicate_rows() {
    let mut panel = Subagents::default();
    for _ in 0..3 {
        observe(&mut panel, "t1", "Scout", "tool: read", false);
    }
    assert_eq!(shown(&panel, 80).len(), 2);
}

#[test]
fn a_label_needs_the_exact_task_prefix() {
    let mut panel = Subagents::default();
    panel.observe("s1", "t1", "task:Scout", "queued", false);
    panel.observe("s1", "t2", "task: ", "queued", false);
    assert_eq!(panel.height(8), 0);
}

#[test]
fn a_percent_prefixed_summary_still_updates_the_row() {
    let mut panel = Subagents::default();
    observe(&mut panel, "t1", "Scout", "42% · tool: read", false);
    assert!(shown(&panel, 80)[1].contains("tool: read"));
}

#[test]
fn a_narrow_panel_truncates_every_row() {
    let mut panel = Subagents::default();
    observe(
        &mut panel,
        "t1",
        "A very long child name that does not fit",
        "result: a very long result that does not fit either",
        true,
    );
    for width in [12u16, 20, 60] {
        for line in shown(&panel, width) {
            assert!(line.width() <= usize::from(width), "{line:?} is wider than {width}");
        }
    }
}

#[test]
fn running_rows_displace_finished_ones_and_count_the_hidden() {
    let mut panel = Subagents::default();
    for index in 0..4 {
        observe(
            &mut panel,
            &format!("done{index}"),
            &format!("Finished {index}"),
            &format!("result: done {index}"),
            true,
        );
    }
    for index in 0..2 {
        observe(
            &mut panel,
            &format!("live{index}"),
            &format!("Running {index}"),
            "tool: read",
            false,
        );
    }
    let rows = shown(&panel, 80);
    assert_eq!(rows.len(), 4, "the panel keeps its heading and three rows");
    assert!(rows[0].contains("2 running"));
    assert!(rows[0].contains("3 more"));
    assert!(rows.iter().any(|row| row.contains("Running 0")));
    assert!(rows.iter().any(|row| row.contains("Running 1")));
    assert!(rows.iter().any(|row| row.contains("Finished 3")));
    assert!(!rows.iter().any(|row| row.contains("Finished 0")));
}

#[test]
fn an_ordinary_background_event_draws_no_panel() {
    let (_sender, receiver) = std::sync::mpsc::channel();
    let mut app = crate::app::App::new("socket · session".to_string(), receiver);
    app.apply_event(&ApiEvent::BackgroundProgress {
        session_id: "s1".into(),
        task_id: "job".into(),
        label: "bash".into(),
        percent: None,
        summary: "tool: read".into(),
        done: false,
    });
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).expect("test backend");
    crate::draw(&mut terminal, &mut app).expect("draw");
    let screen = format!("{}", terminal.backend());
    assert!(!screen.contains("Subagents"), "{screen}");
}

#[test]
fn a_task_progress_event_draws_the_panel() {
    let (_sender, receiver) = std::sync::mpsc::channel();
    let mut app = crate::app::App::new("socket · session".to_string(), receiver);
    app.apply_event(&ApiEvent::BackgroundProgress {
        session_id: "s1".into(),
        task_id: "t1".into(),
        label: "task: Scout".into(),
        percent: None,
        summary: "tool: read".into(),
        done: false,
    });
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).expect("test backend");
    crate::draw(&mut terminal, &mut app).expect("draw");
    let screen = format!("{}", terminal.backend());
    assert!(screen.contains("Subagents"), "{screen}");
    assert!(screen.contains("Scout"), "{screen}");
    assert!(screen.contains("tool: read"), "{screen}");
}
