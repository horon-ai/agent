//! Terminal app behavior under harness events.

use super::*;
use std::time::{Duration, Instant};

fn app() -> App {
    let (_sender, receiver) = mpsc::channel();
    App::new("socket · session".to_string(), receiver)
}

#[test]
fn status_line_shows_model_and_state() {
    let mut app = app();
    app.apply_event(&ApiEvent::ModelInfo {
        session_id: "s1".into(),
        provider: Some("anthropic".into()),
        model: Some("claude-sonnet-4".into()),
        reasoning_effort: None,
        auth_method: None,
    });
    assert_eq!(
        app.status_line(),
        "socket · session · claude-sonnet-4 · anthropic · idle".to_string()
    );
    app.pending_turn = true;
    assert!(app.status_line().ends_with("running"));
}

#[test]
fn approval_resolves_only_for_its_own_request() {
    let mut app = app();
    app.apply_event(&ApiEvent::ApprovalPending {
        session_id: "s1".into(),
        request_id: "r1".into(),
        action: "bash".into(),
        expires_at: None,
    });
    app.apply_event(&ApiEvent::ApprovalResolved {
        session_id: "s1".into(),
        request_id: "other".into(),
        approved: true,
        via: "file".into(),
        resolved_by: "tool".into(),
    });
    assert!(app.prompt.is_some(), "an unrelated resolution closed the prompt");
    app.apply_event(&ApiEvent::ApprovalResolved {
        session_id: "s1".into(),
        request_id: "r1".into(),
        approved: false,
        via: "inline".into(),
        resolved_by: "tool".into(),
    });
    assert!(app.prompt.is_none());
}

#[test]
fn turn_stopped_clears_the_pending_flag() {
    let mut app = app();
    app.pending_turn = true;
    app.apply_event(&ApiEvent::TurnStopped {
        session_id: "s1".into(),
        reason: horon_agent_sdk::api::TurnStopReason::Failure,
        message: "provider failed".into(),
        provider_stop_reason: None,
    });
    assert!(!app.pending_turn);
    assert!(
        app.transcript
            .items()
            .iter()
            .any(|item| item == &crate::transcript::Item::Warning("provider failed".to_string()))
    );
}

/// The settings a global `tui.toml` holding `text` resolves to.
fn settings_with(text: &str) -> crate::settings::Settings {
    let dir = tempfile::tempdir().expect("temporary directory");
    let global = dir.path().join("tui.toml");
    std::fs::write(&global, text).expect("write the fixture settings file");
    let sources = crate::settings::Sources {
        global,
        project: None,
        configs: Vec::new(),
    };
    let mut warnings = Vec::new();
    let mut layers = crate::settings::layers::LayerSet::new(&sources);
    layers.refresh(&mut warnings);
    let (settings, resolve_warnings) = layers.resolve(|_: &str| None);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(resolve_warnings.is_empty(), "{resolve_warnings:?}");
    settings
}

fn turn_usage_on(app: &mut App) {
    app.refresh_settings(&settings_with("[transcript]\nturn_usage = true\n"));
}

fn report_usage(app: &mut App, input: u64, output: u64) {
    app.apply_event(&usage(input, output, None, None));
}

fn usage(input: u64, output: u64, cache_read: Option<u64>, cache_creation: Option<u64>) -> ApiEvent {
    ApiEvent::TokenUsage {
        session_id: "s1".into(),
        input,
        output,
        cache_read_input: cache_read,
        cache_creation_input: cache_creation,
    }
}

fn delta() -> ApiEvent {
    ApiEvent::TextDelta {
        session_id: "s1".into(),
        text: "word".into(),
        message_id: Some("m1".into()),
    }
}

/// Deliver one provider call to the running turn: a token at each of `tokens_ms`
/// after `start`, then its usage report.
fn timed_call(app: &mut App, start: Instant, tokens_ms: &[u64], report: &ApiEvent) {
    for ms in tokens_ms {
        app.transcript
            .measure_turn_at(&delta(), start + Duration::from_millis(*ms));
    }
    app.transcript.measure_turn_at(report, start + Duration::from_secs(600));
}

fn end_turn(app: &mut App) {
    app.apply_event(&ApiEvent::TurnDone {
        session_id: "s1".into(),
        pending_soft_interrupts: None,
    });
}

/// The footers in the transcript, oldest first.
fn footers(app: &App) -> Vec<crate::transcript::TurnMetrics> {
    app.transcript
        .items()
        .iter()
        .filter_map(|item| match item {
            crate::transcript::Item::TurnUsage(metrics) => Some(*metrics),
            _ => None,
        })
        .collect()
}

/// The text one drawn row carries.
fn line_text(line: &ratatui::text::Line<'static>) -> String {
    line.spans.iter().map(|span| span.content.as_ref()).collect()
}

/// The rows the pane draws for one footer.
fn footer_text(app: &App, metrics: crate::transcript::TurnMetrics) -> String {
    let look = crate::item_lines::Look::new(app, 80);
    let item = crate::transcript::Item::TurnUsage(metrics);
    let rows = crate::item_lines::lines(&item, &look, None);
    rows.iter()
        .map(|row| line_text(row.line()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The seconds form `format_elapsed` uses below one minute.
fn short_time(millis: u64) -> String {
    format!("{:.1}s", millis as f64 / 1000.0)
}

#[test]
fn completed_turns_draw_their_own_speed_cache_hit_and_time() {
    let mut app = app();
    turn_usage_on(&mut app);
    for (id, output, read) in [("m1", 150, 900), ("m2", 300, 500)] {
        app.transcript.begin_turn();
        // The answer goes in directly, so the injected times are the only ones
        // the turn measures.
        app.transcript.text_delta(Some(id), "answer");
        timed_call(
            &mut app,
            Instant::now(),
            &[0, 1_000],
            &usage(1_000, output, Some(read), None),
        );
        end_turn(&mut app);
    }

    let shape: Vec<&str> = app
        .transcript
        .items()
        .iter()
        .map(|item| match item {
            crate::transcript::Item::Assistant(_) => "answer",
            crate::transcript::Item::TurnUsage(_) => "footer",
            _ => "other",
        })
        .collect();
    assert_eq!(shape, ["answer", "footer", "answer", "footer"]);
    let footers = footers(&app);
    assert_eq!(
        footer_text(&app, footers[0]),
        format!(
            "TPS 150.0 tok/s. Cache hit 90.0%, {}",
            short_time(footers[0].elapsed_ms)
        )
    );
    assert_eq!(
        footer_text(&app, footers[1]),
        format!(
            "TPS 300.0 tok/s. Cache hit 50.0%, {}",
            short_time(footers[1].elapsed_ms)
        )
    );
}

#[test]
fn speed_counts_only_the_time_each_call_spent_streaming() {
    let mut app = app();
    turn_usage_on(&mut app);
    app.transcript.begin_turn();
    let start = Instant::now();
    // 100 tokens in 400 ms, then after a long tool run 200 tokens in 600 ms.
    timed_call(&mut app, start, &[2_000, 2_200, 2_400], &usage(10, 100, None, None));
    timed_call(&mut app, start, &[60_000, 60_600], &usage(10, 200, None, None));
    // A reply delivered in one piece has no duration, so its tokens are left out.
    timed_call(&mut app, start, &[90_000], &usage(10, 5_000, None, None));
    end_turn(&mut app);

    assert_eq!(footers(&app)[0].speed, Some((300, 1_000)));
}

#[test]
fn a_retracted_attempt_does_not_lengthen_the_retry() {
    let mut app = app();
    turn_usage_on(&mut app);
    app.transcript.begin_turn();
    let start = Instant::now();
    app.transcript.measure_turn_at(&delta(), start);
    app.transcript.measure_turn_at(
        &ApiEvent::TextReplace {
            session_id: "s1".into(),
            text: String::new(),
            message_id: Some("m1".into()),
        },
        start + Duration::from_secs(1),
    );
    timed_call(&mut app, start, &[30_000, 31_000], &usage(10, 80, None, None));
    end_turn(&mut app);

    assert_eq!(footers(&app)[0].speed, Some((80, 1_000)));
}

#[test]
fn speed_is_left_out_when_too_little_was_streamed() {
    let mut app = app();
    turn_usage_on(&mut app);
    app.transcript.begin_turn();
    timed_call(&mut app, Instant::now(), &[0, 499], &usage(1_000, 50, Some(0), None));
    end_turn(&mut app);

    let metrics = footers(&app)[0];
    assert_eq!(
        footer_text(&app, metrics),
        format!("Cache hit 0.0%, {}", short_time(metrics.elapsed_ms)),
        "a reported zero is a miss and is drawn"
    );
}

#[test]
fn cache_hit_counts_the_prompt_once_under_either_accounting() {
    let mut app = app();
    turn_usage_on(&mut app);
    // `input` already contains the cached tokens.
    app.transcript.begin_turn();
    report_usage_with_cache(&mut app, 1_000, Some(600), None);
    report_usage_with_cache(&mut app, 1_000, None, None);
    end_turn(&mut app);
    // `input` is only the uncached remainder, beside the cache counts.
    app.transcript.begin_turn();
    report_usage_with_cache(&mut app, 4, Some(900), Some(96));
    end_turn(&mut app);

    let footers = footers(&app);
    assert_eq!(footers[0].cache, Some((600, 2_000)));
    assert_eq!(footers[1].cache, Some((900, 1_000)));
}

fn report_usage_with_cache(app: &mut App, input: u64, read: Option<u64>, creation: Option<u64>) {
    app.apply_event(&usage(input, 10, read, creation));
}

#[test]
fn turn_usage_is_on_until_a_setting_turns_it_off() {
    let mut app = app();
    app.refresh_settings(&crate::settings::Settings::defaults());
    app.transcript.begin_turn();
    end_turn(&mut app);
    assert_eq!(footers(&app).len(), 1, "the footer is on by default");

    app.refresh_settings(&settings_with("[transcript]\nturn_usage = false\n"));
    app.transcript.begin_turn();
    end_turn(&mut app);
    assert_eq!(footers(&app).len(), 1, "no footer once it is turned off");
}

#[test]
fn a_turn_without_reported_usage_draws_only_its_time() {
    let mut app = app();
    turn_usage_on(&mut app);
    app.transcript.begin_turn();
    end_turn(&mut app);

    let footers = footers(&app);
    assert_eq!(footers.len(), 1);
    assert_eq!(footer_text(&app, footers[0]), short_time(footers[0].elapsed_ms));
}

#[test]
fn usage_too_large_to_add_saturates() {
    let mut app = app();
    turn_usage_on(&mut app);
    app.transcript.begin_turn();
    app.apply_event(&usage(u64::MAX, 1, Some(u64::MAX), None));
    app.apply_event(&usage(1, 1, Some(1), None));
    end_turn(&mut app);

    assert_eq!(footers(&app)[0].cache, Some((u64::MAX, u64::MAX)));
}

#[test]
fn a_turn_the_client_did_not_start_draws_no_footer() {
    let mut app = app();
    turn_usage_on(&mut app);
    report_usage(&mut app, 100, 10);
    end_turn(&mut app);

    assert!(
        footers(&app).is_empty(),
        "a turn another client ran has no start this client measured"
    );
}

#[test]
fn clearing_the_conversation_drops_the_turn_in_progress() {
    let mut app = app();
    turn_usage_on(&mut app);
    app.transcript.begin_turn();
    app.transcript.clear();
    end_turn(&mut app);

    assert!(
        footers(&app).is_empty(),
        "the turn's footer would sit under a conversation that is gone"
    );
}

#[test]
fn a_long_turn_draws_minutes() {
    let app = app();
    let metrics = crate::transcript::TurnMetrics {
        elapsed_ms: 65_500,
        speed: Some((1_458, 10_000)),
        cache: Some((996, 1_000)),
    };
    assert_eq!(
        footer_text(&app, metrics),
        "TPS 145.8 tok/s. Cache hit 99.6%, 1m 05s"
    );
}

#[test]
fn args_parse_goal_flag_accepts_space_and_equals_forms() {
    let spaced = crate::Args::parse([
        "--goal".to_string(),
        "Ship".to_string(),
        "--goal-budget".to_string(),
        "1200".to_string(),
    ])
    .expect("space-separated goal flags parse");
    assert_eq!(spaced.goal.as_deref(), Some("Ship"));
    assert_eq!(spaced.goal_budget, Some(1200));

    let equals = crate::Args::parse(["--goal=Ship=v2".to_string(), "--goal-budget=1200".to_string()])
        .expect("equals-form goal flags parse");
    assert_eq!(equals.goal.as_deref(), Some("Ship=v2"));
    assert_eq!(equals.goal_budget, Some(1200));

    assert_eq!(
        crate::Args::parse(["--goal=".to_string(), "--goal-budget=1200".to_string()]),
        Err("--goal needs a nonempty objective".to_string())
    );
    assert_eq!(
        crate::Args::parse(["--goal=   ".to_string(), "--goal-budget=1200".to_string()]),
        Err("--goal needs a nonempty objective".to_string())
    );
    assert_eq!(
        crate::Args::parse(["--goal=Ship".to_string(), "--goal-budget=0".to_string()]),
        Err("--goal-budget needs a positive token count".to_string())
    );
    assert_eq!(
        crate::Args::parse(["--goal=Ship".to_string(), "--goal-budget=abc".to_string()]),
        Err("--goal-budget needs a positive token count".to_string())
    );
    assert_eq!(
        crate::Args::parse(["--goal=Ship".to_string()]),
        Err("--goal and --goal-budget must be used together".to_string())
    );
}

#[test]
fn args_parse_plan_flag_is_bare_and_new_session_only() {
    let parsed = crate::Args::parse(["--plan".to_string()]).expect("--plan parses");
    assert!(parsed.plan);
    assert_eq!(
        crate::Args::parse(["--plan=true".to_string()]),
        Err("unknown argument: --plan=true".to_string())
    );
    assert_eq!(
        crate::Args::parse(["--plan".to_string(), "--session".to_string(), "sess-1".to_string(),]),
        Err("--plan can only be used when starting a new session".to_string())
    );
    assert_eq!(
        crate::Args::parse(["--plan".to_string(), "--gallery".to_string()]),
        Err("--plan can only be used when starting a new session".to_string())
    );
}
