use super::*;

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}

fn parsed(text: &str) -> Loop {
    Loop::parse(&words(text), Language::En).expect(text)
}

#[test]
fn a_loop_names_its_interval_and_count_in_any_order_or_neither() {
    let check = |every, times| Loop {
        every,
        times,
        prompt: "check the deploy".to_owned(),
    };
    assert_eq!(parsed("check the deploy"), check(Duration::minutes(10), None));
    assert_eq!(parsed("90s check the deploy"), check(Duration::seconds(90), None));
    assert_eq!(parsed("2h x6 check the deploy"), check(Duration::hours(2), Some(6)));
    assert_eq!(parsed("x6 1d check the deploy"), check(Duration::days(1), Some(6)));
}

#[test]
fn only_the_first_words_are_options() {
    let wanted = parsed("5m tail the log for 10m and count x3");
    assert_eq!(wanted.every, Duration::minutes(5));
    assert_eq!(wanted.times, None);
    assert_eq!(wanted.prompt, "tail the log for 10m and count x3");
    // The terminal client leaves a line break in front of the word after it.
    let lines = ["5m", "\nfix", "these:", "\n-", "one"].map(str::to_owned);
    assert_eq!(
        Loop::parse(&lines, Language::En).expect("a loop").prompt,
        "fix these: \n- one"
    );
}

#[test]
fn a_loop_that_runs_too_often_or_never_is_refused() {
    for text in ["30s check", "8d check", "10m", "x0 check", "10m x3"] {
        assert!(Loop::parse(&words(text), Language::En).is_err(), "{text}");
    }
}

struct Home {
    _home: tempfile::TempDir,
    _environment: crate::auth::test_sandbox::AuthTestSandbox,
}

fn home() -> Home {
    let environment = crate::auth::test_sandbox::AuthTestSandbox::new().expect("a sandbox");
    let home = tempfile::tempdir().expect("a home");
    crate::env::set_var("HORON_HOME", home.path());
    Home {
        _home: home,
        _environment: environment,
    }
}

fn run(session: &str, text: &str) -> (Value, String) {
    command(session, &words(text)).expect(text)
}

#[test]
fn a_session_lists_and_stops_only_its_own_loops() {
    let _home = home();
    let (first, _) = run("ses_a", "10m first");
    run("ses_a", "20m second");
    run("ses_b", "30m other");

    let id = first["started"].as_str().expect("an id").to_owned();
    let (_, listed) = run("ses_a", "");
    assert!(
        listed.contains("first") && listed.contains("second") && !listed.contains("other"),
        "{listed}"
    );

    let (stopped, _) = run("ses_a", &format!("stop {id}"));
    assert_eq!(stopped["stopped"], json!([id]));
    assert_eq!(stopped["loops"].as_array().map(Vec::len), Some(1));
    assert!(command("ses_a", &words(&format!("stop {id}"))).is_err(), "it is gone");

    run("ses_a", "stop");
    let (left, _) = run("ses_b", "list");
    assert_eq!(left["loops"][0]["prompt"], "other");
}

#[test]
fn a_waiting_loop_keeps_the_daemon_until_it_is_stopped() {
    let _home = home();
    assert!(!keeps_daemon());
    run("ses_keep", "10m check");
    assert!(keeps_daemon());
    run("ses_keep", "stop");
    assert!(!keeps_daemon());
}

#[test]
fn a_loop_comes_back_until_its_runs_are_used_up() {
    let _home = home();
    run("ses_runs", "10m x2 check");
    let delivered = || AmbientManager::new().expect("the queue").take_ready_direct_items();
    let make_due = || {
        let mut manager = AmbientManager::new().expect("the queue");
        let item = of_session(&manager, "ses_runs")[0].clone();
        manager.postpone(&item, Duration::seconds(-1)).expect("moved");
    };

    // Due at once, and then after the interval.
    assert_eq!(delivered().len(), 1);
    assert!(delivered().is_empty());
    make_due();
    assert_eq!(delivered().len(), 1);
    assert!(of_session(&AmbientManager::new().expect("the queue"), "ses_runs").is_empty());
}

#[test]
fn a_loop_stopped_while_it_waits_for_its_session_stays_stopped() {
    let _home = home();
    run("ses_busy", "10m check");
    let taken = AmbientManager::new().expect("the queue").take_ready_direct_items();
    run("ses_busy", "stop");
    AmbientManager::new()
        .expect("the queue")
        .postpone(&taken[0], Duration::seconds(15))
        .expect("nothing to move");
    let (left, _) = run("ses_busy", "list");
    assert_eq!(left["loops"], json!([]));
}

#[test]
fn stop_with_unknown_non_sched_id_errors_instead_of_starting_a_new_loop() {
    let _home = home();
    let err = command("ses_typo", &words("stop typo_id")).expect_err("unknown id must error");
    assert!(err.to_string().contains("typo_id"), "{err}");
    let extra = command("ses_typo", &words("stop id_1 id_2")).expect_err("extra stop args must error");
    assert!(extra.to_string().contains("/loop stop [id]"), "{extra}");
    let (listed, _) = run("ses_typo", "list");
    assert_eq!(listed["loops"], json!([]));
}

#[test]
fn korean_prompt_loops_start_list_and_stop_cleanly() {
    let _home = home();
    let (started, msg) = run("ses_kr", "5m x3 배포 상태를 한글로 확인해 주세요");
    let id = started["started"].as_str().expect("id").to_owned();
    assert!(msg.contains("배포 상태를 한글로 확인해 주세요"), "{msg}");
    let (listed, _) = run("ses_kr", "list");
    assert_eq!(listed["loops"][0]["prompt"], "배포 상태를 한글로 확인해 주세요");
    let (stopped, _) = run("ses_kr", &format!("stop {id}"));
    assert_eq!(stopped["stopped"], json!([id]));
}
