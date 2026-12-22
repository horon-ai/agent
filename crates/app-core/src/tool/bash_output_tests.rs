//! Formatting, timeout and environment behavior of the `bash` tool.
//!
//! These are the checks that used to sit inline in `bash.rs`; they live here so
//! that file stays inside its code-size budget. Every path below resolves
//! through `super::` exactly as before, because this module is a child of the
//! same `bash` module.

use super::build_shell_command;
#[tokio::test]
async fn build_shell_command_uses_cmd_and_executes_command() {
    // Only the `cmd.exe` path can run this; a POSIX shell has no `echo`
    // built-in difference to check here.
    if horon_agent_platform::term::shell_is_posix() {
        return;
    }
    let output = build_shell_command("echo hello-from-cmd", false, None, None)
        .expect("a shell command")
        .output()
        .await
        .expect("run cmd command");
    assert!(output.status.success(), "cmd command should succeed");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.to_ascii_lowercase().contains("hello-from-cmd"),
        "unexpected stdout: {}",
        stdout
    );

    let probe_path = std::env::temp_dir().join(format!("horon-agent-cmd-quoting-probe-{}.cmd", std::process::id()));
    std::fs::write(
        &probe_path,
        concat!(
            "@echo off\r\n",
            "if \"%~1\"==\"text with spaces\" if \"%~2\"==\"\" (\r\n",
            "  echo quoted-argument-ok\r\n",
            "  exit /b 0\r\n",
            ")\r\n",
            "echo first=[%~1] second=[%~2]\r\n",
            "exit /b 1\r\n",
        ),
    )
    .expect("write cmd quoting probe");

    let quoted_command = format!("call \"{}\" \"text with spaces\"", probe_path.display());
    let quoted_output = build_shell_command(&quoted_command, false, None, None)
        .expect("a shell command")
        .output()
        .await
        .expect("run cmd quoting probe");
    let _ = std::fs::remove_file(&probe_path);
    let quoted_stdout = String::from_utf8_lossy(&quoted_output.stdout);
    let quoted_stderr = String::from_utf8_lossy(&quoted_output.stderr);
    assert!(
        quoted_output.status.success(),
        "quoted argument should remain one child-process argument; stdout={quoted_stdout:?} stderr={quoted_stderr:?}"
    );
    assert!(
        quoted_stdout.contains("quoted-argument-ok"),
        "unexpected quoted-command stdout: {quoted_stdout}"
    );
}
