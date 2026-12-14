use super::Args;

fn parse(args: &[&str]) -> Result<Args, String> {
    Args::parse(args.iter().map(|arg| (*arg).to_string()))
}

#[test]
fn resume_opens_the_session_list_on_start() {
    let args = parse(&["--resume", "--cwd", "/work"]).expect("--resume parses");
    assert!(args.resume);
    assert_eq!(args.session, None);
    assert!(!parse(&["--cwd", "/work"]).expect("plain start").resume);
}

#[test]
fn resume_refuses_a_session_and_the_new_session_flags() {
    assert_eq!(
        parse(&["--resume", "--session", "s1"]).expect_err("both"),
        "--resume opens the session list; use --session <id> alone to attach to one"
    );
    assert_eq!(
        parse(&["--resume", "--plan"]).expect_err("plan"),
        "--plan can only be used when starting a new session"
    );
    assert_eq!(
        parse(&["--resume", "--goal", "ship", "--goal-budget", "10"]).expect_err("goal"),
        "--goal can only be used when starting a new session"
    );
}
