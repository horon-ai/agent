use super::Args;

fn parsed(args: &[&str]) -> Args {
    Args::parse(args.iter().map(|arg| (*arg).to_string())).expect("the flags parse")
}

fn refused(args: &[&str]) -> String {
    Args::parse(args.iter().map(|arg| (*arg).to_string())).expect_err("the flags are refused")
}

#[test]
fn resume_opens_the_session_list_on_start() {
    let args = parsed(&["--resume", "--cwd", "/work"]);
    assert!(args.resume);
    assert_eq!(args.session, None);
    assert!(!parsed(&["--cwd", "/work"]).resume);
}

#[test]
fn resume_refuses_a_session_and_the_new_session_flags() {
    assert_eq!(
        refused(&["--resume", "--session", "s1"]),
        "--resume opens the session list; use --session <id> alone to attach to one"
    );
    assert_eq!(
        refused(&["--resume", "--plan"]),
        "--plan can only be used when starting a new session"
    );
    assert_eq!(
        refused(&["--resume", "--goal", "ship", "--goal-budget", "10"]),
        "--goal can only be used when starting a new session"
    );
}
