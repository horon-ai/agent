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

#[test]
fn run_startup_failures_use_the_requested_output_stream() {
    let root = tempfile::tempdir().unwrap();
    for (args, detail) in [
        (&["-C", "absent", "run", "--json", "hi"][..], "absent"),
        (&["run", "--ndjson", "--config", "missing.toml", "hi"], "missing.toml"),
        (&["--provider-profile", "unknown", "run", "--json", "hi"], "unknown"),
        (&["run", "--ndjson", "  "], "empty"),
    ] {
        let output = isolated(root.path()).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let text = String::from_utf8(output.stdout).unwrap();
        if args.contains(&"--ndjson") {
            assert_eq!(text.lines().count(), 1, "{text}");
        }
        let record: serde_json::Value = serde_json::from_str(&text).expect("one JSON error");
        assert_eq!(record["type"], "error");
        assert!(record["message"].as_str().unwrap().contains(detail), "{text}");
    }
}

fn isolated(root: &std::path::Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_horon-agent"));
    cmd.env_clear()
        .current_dir(root)
        .env("HOME", root)
        .env("USERPROFILE", root)
        .env("HORON_HOME", root.join("home"))
        .env("HORON_AGENT_RUNTIME_DIR", root.join("runtime"));
    if let Some(system) = std::env::var_os("SystemRoot") {
        cmd.env("SystemRoot", system);
    }
    cmd
}

#[test]
fn agent_prompt_file_is_relative_to_the_selected_working_directory() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("한 글");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(root.path().join("prompt.txt"), "unrelated instructions").unwrap();
    std::fs::write(project.join("prompt.txt"), "project instructions").unwrap();
    let created = isolated(root.path())
        .env("HORON_HOME", "home")
        .args([
            "-C",
            "한 글",
            "agents",
            "create",
            "helper",
            "--description",
            "demo",
            "--prompt-file",
            "prompt.txt",
        ])
        .output()
        .unwrap();
    assert!(created.status.success(), "{created:?}");
    let shown = isolated(root.path())
        .args(["agents", "show", "helper", "--json"])
        .output()
        .unwrap();
    let agent: serde_json::Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert_eq!(agent["prompt"], "project instructions", "{agent}");
}

#[test]
fn bash_completes_aliases_without_treating_option_values_as_commands() {
    let root = tempfile::tempdir().unwrap();
    let script = invoke(&["completions", "bash"]);
    assert!(script.status.success());
    let file = root.path().join("complete.bash");
    std::fs::write(&file, script.stdout).unwrap();
    let mut child = Command::new("bash");
    child.current_dir(root.path()).env_remove("BASH_ENV").args([
        "--noprofile",
        "--norc",
        "-c",
        r#"
        source ./complete.bash || exit 1
        complete_words() {
            COMP_WORDS=("$@")
            COMP_CWORD=$(($# - 1))
            _horon_complete
            printf '%s\n' "${COMPREPLY[@]}"
        }
        complete_words horon --model run sessions ins
        complete_words horon-agent --provider-profile = session run --nd
        complete_words hrn run --tz
        complete_words horon api --std
    "#,
    ]);
    let output = match child.output() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        result => result.unwrap(),
    };
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().lines().collect::<Vec<_>>(),
        ["inspect", "--ndjson", "--tz", "--stdio"]
    );
}

#[test]
fn config_errors_locate_bad_input_without_echoing_credentials() {
    for overlay in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let mut command = isolated(root.path());
        command.args(["run", "--json", "hi"]);
        let file = if overlay {
            command.args(["--config", "override.toml"]);
            root.path().join("override.toml")
        } else {
            std::fs::create_dir(root.path().join("home")).unwrap();
            root.path().join("home/config.toml")
        };
        std::fs::write(&file, "[providers.demo]\napi_key = \"private-fixture\n").unwrap();
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        let record: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let message = record["message"].as_str().unwrap();
        assert!(
            message.contains(file.file_name().unwrap().to_str().unwrap()) && message.contains("line 2"),
            "{message}"
        );
        for stream in [output.stdout, output.stderr] {
            assert!(!String::from_utf8_lossy(&stream).contains("private-fixture"));
        }
    }
}

#[test]
fn rejected_overlay_value_is_not_echoed_in_run_errors() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("auth.toml"),
        "[providers.demo]\nauth = \"private-fixture\"\n",
    )
    .unwrap();
    let output = isolated(root.path())
        .args(["run", "--ndjson", "--config", "auth.toml", "hi"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let record: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(record["message"].as_str().unwrap().contains("auth.toml"));
    for stream in [output.stdout, output.stderr] {
        assert!(!String::from_utf8_lossy(&stream).contains("private-fixture"));
    }
}

#[test]
fn closed_pipe_during_a_startup_error_exits_quietly() {
    let root = tempfile::tempdir().unwrap();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = isolated(root.path())
        .args(["-C", "absent", "run", "--ndjson", "hi"])
        .stdout(writer)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(141), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn changing_legacy_display_settings_keeps_comments_and_can_restore_auto() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let config = home.join("config.toml");
    std::fs::write(
        &config,
        "# team defaults\nlanguage = \"en\" # voice\ntimezone = \"UTC\" # local clock\n[display]\ntimezone = \"Asia/Seoul\" # override\n",
    )
    .unwrap();
    for (key, value) in [("language", "ko"), ("timezone", "auto")] {
        let result = isolated(root.path())
            .args(["config", "set", key, value])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        let result = isolated(root.path()).args(["config", "get", key]).output().unwrap();
        assert_eq!(
            String::from_utf8(result.stdout).unwrap().split_whitespace().next(),
            Some(value)
        );
    }
    let text = std::fs::read_to_string(config).unwrap();
    for comment in ["# team defaults", "# voice", "# local clock", "# override"] {
        assert!(text.contains(comment), "{text}");
    }
}
