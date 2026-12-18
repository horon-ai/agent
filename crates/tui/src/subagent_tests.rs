//! What the subagent panel promises: task children only, one row per child
//! updated in place until the child finishes, and a bounded,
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

    observe(&mut panel, "t1", "Scout", "error: grep", false);
    assert!(shown(&panel, 120)[1].contains("error: grep"));
}

#[test]
fn a_result_ends_the_row_without_a_completion() {
    let mut panel = Subagents::default();
    for summary in ["result: found two", "100% · result:", "completed"] {
        observe(&mut panel, summary, "Scout", "running", false);
        observe(&mut panel, summary, "Scout", summary, false);
        assert!(shown(&panel, 120).is_empty(), "{summary}");
        observe(&mut panel, summary, "Scout", "tool: grep", false);
        assert_eq!(panel.height(8), 0, "late progress after {summary}");
    }
}

#[test]
fn an_async_completion_settles_the_same_row() {
    let mut panel = Subagents::default();
    observe(&mut panel, "t1", "Scout", "tool: read", false);
    observe(&mut panel, "t2", "Review", "queued", false);
    observe(&mut panel, "t1", "Scout", "", true);
    let rows = shown(&panel, 120);
    assert_eq!(rows.len(), 2);
    assert!(rows[0].contains("1 running"));
    assert!(rows[1].contains("Review"));
}

#[test]
fn a_full_panel_ignores_late_progress_for_a_finished_task() {
    let mut panel = Subagents::default();
    observe(&mut panel, "t1", "Scout", "result: finished", true);
    for index in 0..32 {
        let id = format!("live{index}");
        observe(&mut panel, &id, &format!("Child {index}"), "running", false);
    }
    observe(&mut panel, "t1", "Scout", "tool: read", false);
    let rows = shown(&panel, 120);
    assert!(rows[0].contains("32 running"));
    assert!(rows[1].contains("Child 0"));
}

#[test]
fn failed_and_cancelled_tasks_stay_hidden_after_late_events() {
    let mut panel = Subagents::default();
    for summary in ["failed: disk full", "failed:", "cancelled"] {
        observe(&mut panel, summary, "Scout", "running", false);
        observe(&mut panel, summary, "Scout", summary, false);
        assert_eq!(panel.height(8), 0);
        observe(&mut panel, summary, "Scout", "tool: retry", false);
        assert_eq!(panel.height(8), 0);
        observe(&mut panel, summary, "Scout", "completed", true);
        assert_eq!(panel.height(8), 0);
    }
}

#[test]
fn a_session_change_clears_the_panel() {
    let mut panel = Subagents::default();
    observe(&mut panel, "t1", "Previous", "completed", true);
    observe(&mut panel, "t2", "Scout", "tool: read", false);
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
        "tool: a very long tool name that does not fit either",
        false,
    );
    for width in [12u16, 20, 60] {
        for line in shown(&panel, width) {
            assert!(line.width() <= usize::from(width), "{line:?} is wider than {width}");
        }
    }
}

#[test]
fn a_row_shows_the_profile_the_agent_reported() {
    let mut panel = Subagents::default();
    for summary in ["queued", "agent: worker · gpt-x · high", "running"] {
        observe(&mut panel, "t1", "fix-1", summary, false);
    }
    let rows = shown(&panel, 120);
    assert_eq!(rows.len(), 2, "the profile must not add a row");
    assert!(rows[1].contains("fix-1 (worker · gpt-x · high) · running"), "{rows:?}");

    observe(
        &mut panel,
        "t1",
        "fix-1",
        "50% · agent: default (requested nope) · m · low",
        false,
    );
    assert!(shown(&panel, 120)[1].contains("fix-1 (default (requested nope) · m · low)"));

    observe(&mut panel, "t1", "fix-1", "agent: worker · gpt-x", false);
    assert!(shown(&panel, 120)[1].contains("fix-1 (worker · gpt-x) · running"));
}

#[test]
fn an_empty_or_unknown_summary_sets_no_profile() {
    let mut panel = Subagents::default();
    observe(&mut panel, "t1", "fix-1", "running", false);
    let before = shown(&panel, 120);
    for summary in ["agent: ", "agent:", "agent: \u{1b}\u{7}", "weird: x"] {
        observe(&mut panel, "t1", "fix-1", summary, false);
        assert_eq!(shown(&panel, 120), before, "{summary:?}");
    }
    assert!(!before[1].contains('('), "{before:?}");

    observe(&mut panel, "t2", "fix-2", "agent: ", false);
    assert!(!shown(&panel, 120)[2].contains('('));
}

#[test]
fn profile_control_characters_are_dropped_and_a_long_profile_stays_in_the_row() {
    let mut panel = Subagents::default();
    observe(&mut panel, "t1", "fix-1", "agent: wor\u{1b}[31mker\n· gpt-x", false);
    assert!(shown(&panel, 120)[1].contains("fix-1 (wor[31mker· gpt-x) · queued"));

    let long = format!("agent: {}", "r".repeat(300));
    observe(&mut panel, "t1", "fix-1", &long, false);
    observe(&mut panel, "t1", "fix-1", "tool: read", false);
    let rows = shown(&panel, 120);
    assert!(rows[1].contains("tool: read"), "{rows:?}");
    for width in [10, 30, 60] {
        for line in shown(&panel, width) {
            assert!(line.width() <= usize::from(width), "{line:?} is wider than {width}");
        }
    }
}

#[test]
fn running_rows_displace_finished_ones_and_count_the_hidden() {
    let mut panel = Subagents::default();
    for index in 0..5 {
        let id = format!("t{index}");
        observe(&mut panel, &id, &format!("Worker {index}"), "running", false);
    }
    observe(&mut panel, "t0", "Worker 0", "result: done", false);
    let rows = shown(&panel, 80);
    assert_eq!(rows.len(), 4);
    assert!(rows[0].contains("4 running · 1 more"));
    assert!(rows[1].contains("Worker 1"));
    assert!(rows[3].contains("Worker 3"));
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
fn live_panels_disappear_when_finished_and_return_for_new_work() {
    use horon_agent_sdk::todo::TodoItem;

    let (_sender, receiver) = std::sync::mpsc::channel();
    let mut app = crate::app::App::new("socket · session".to_string(), receiver);
    app.session_id = Some("s1".into());
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("test backend");
    let mut render = |id: &str, status: &str, done: bool| {
        let item = TodoItem {
            id: "check".into(),
            content: "Check changes".into(),
            status: status.into(),
            ..TodoItem::default()
        };
        app.set_todos("s1", vec![item], None);
        app.apply_event(&ApiEvent::BackgroundProgress {
            session_id: "s1".into(),
            task_id: id.into(),
            label: "task: Scout".into(),
            percent: None,
            summary: if done { "completed" } else { "running" }.into(),
            done,
        });
        crate::draw(&mut terminal, &mut app).expect("draw");
        format!("{}", terminal.backend())
    };
    let active = render("t1", "pending", false);
    assert!(active.contains("Scout") && active.contains("Check changes"), "{active}");
    let working = render("t1", "completed", false);
    assert!(working.contains("Scout") && !working.contains("Todos"), "{working}");
    let settled = render("t1", "completed", true);
    for text in ["Todos", "Check changes", "Subagents", "Scout"] {
        assert!(!settled.contains(text), "{settled}");
    }
    let reopened = render("t1", "in_progress", true);
    assert!(!reopened.contains("Scout") && reopened.contains("Check changes"));
    let next = render("t2", "in_progress", false);
    assert!(next.contains("Scout") && next.contains("Check changes"), "{next}");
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
