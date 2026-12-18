//! Process-level regressions for clap's CLI exit status and output streams.
use std::process::{Command, Output};

fn invoke(args: &[&str]) -> Output {
    let root = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_horon-agent"))
        .current_dir(root.path())
        .env_clear()
        .env("HOME", root.path())
        .env("HORON_HOME", root.path().join("horon-agent"))
        .env("NO_COLOR", "1")
        .args(args)
        .output()
        .expect("run horon-agent CLI");
    assert!(
        !root.path().join("horon-agent").exists(),
        "parsing must exit before creating application state"
    );
    output
}

#[test]
fn unknown_subcommand_exits_with_usage_error() {
    let output = invoke(&["definitely-not-a-command"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("unrecognized subcommand 'definitely-not-a-command'"));
    assert!(stderr.contains("Usage:"));
}
