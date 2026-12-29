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

#[test]
fn a_blank_folder_variable_puts_nothing_in_the_working_directory() {
    let (home, project) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut command = Command::new(env!("CARGO_BIN_EXE_horon-agent"));
    command
        .current_dir(project.path())
        .env_clear()
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("HORON_HOME", "  ")
        .env("HORON_AGENT_RUNTIME_DIR", " ")
        .env("TMPDIR", "")
        .args(["config", "check"]);
    if let Some(root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", root);
    }
    let output = command.output().expect("run horon-agent CLI");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let config = home.path().join(".horon").join("config.toml");
    assert!(stdout.contains(&config.display().to_string()), "{output:?}");
    assert_eq!(std::fs::read_dir(project.path()).unwrap().count(), 0);
}
