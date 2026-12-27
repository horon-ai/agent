//! What a call means, and a whole session against debugpy.

use super::*;
use crate::tool::ToolExecutionMode;

fn context(session_id: &str, folder: &Path) -> ToolContext {
    ToolContext {
        session_id: session_id.to_owned(),
        message_id: "debug-test".to_owned(),
        tool_call_id: "call".to_owned(),
        working_dir: Some(folder.to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::Direct,
    }
}

async fn call(ctx: &ToolContext, input: Value) -> String {
    match DebugTool.execute(input, ctx.clone()).await {
        Ok(output) => output.output,
        Err(error) => format!("refused: {error:#}"),
    }
}

#[test]
fn a_breakpoint_is_a_line_or_a_function_with_an_optional_condition() {
    let folder = tempfile::tempdir().expect("a folder");
    let base = canonical(folder.path()).expect("a real path");
    std::fs::write(base.join("a.py"), "x = 1\n").expect("a file");
    let wanted = ["a.py:12 if n == 3", "Store::open", "total if len(items) > 2"].map(str::to_string);
    let set = |place, condition: Option<&str>| Breakpoint {
        place,
        condition: condition.map(str::to_string),
    };
    let line = Place::Line {
        path: base.join("a.py"),
        line: 12,
    };
    assert_eq!(
        breakpoints(&wanted, &base).expect("breakpoints"),
        [
            set(line, Some("n == 3")),
            set(Place::Function("Store::open".into()), None),
            set(Place::Function("total".into()), Some("len(items) > 2")),
        ]
    );
    for wrong in ["a.py:0", "missing.py:3", " "] {
        assert!(breakpoints(&[wrong.to_string()], &base).is_err(), "{wrong:?}");
    }
}

#[test]
fn only_a_look_at_a_stopped_program_is_read_only() {
    let effects = |action: &str| DebugTool.effects_for_input(&json!({"action": action}));
    for looking in ["stack", "variables", "threads", "output"] {
        assert!(effects(looking).parallel_safe(), "{looking}");
    }
    for running in [
        "start",
        "attach",
        "continue",
        "step",
        "evaluate",
        "breakpoints",
        "unknown",
    ] {
        assert!(effects(running).processes() && effects(running).writes(), "{running}");
    }
}

#[tokio::test]
async fn a_program_that_bash_refuses_is_refused_here_too() {
    let folder = tempfile::tempdir().expect("a folder");
    let ctx = context("debug-refused", folder.path());
    // Only its name is `rm`, so nothing is lost should the check ever let it by.
    std::fs::write(folder.path().join("rm"), "").expect("a file");
    let told = call(&ctx, json!({"action": "start", "program": "rm", "args": ["-rf", "/"]})).await;
    assert!(told.starts_with("refused: The debugger did not start it."), "{told}");
    let told = call(&ctx, json!({"action": "continue"})).await;
    assert!(told.contains("nothing is being debugged"), "{told}");
}

#[tokio::test]
async fn invalid_arguments_surface_serde_detail_in_display_error() {
    let folder = tempfile::tempdir().expect("a folder");
    let ctx = context("debug-bad-args", folder.path());
    let err = DebugTool
        .execute(json!({"action": "status"}), ctx)
        .await
        .expect_err("unknown action variant must fail");
    let display = err.to_string();
    assert!(
        display.contains("invalid debug arguments") && display.contains("status"),
        "Display error must keep serde detail for the model: {display}"
    );
}

#[test]
fn debug_source_omits_restricted_files_and_rejects_unknown_fields() {
    let _lock = crate::storage::lock_test_env();
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let workspace = temp.path().join("ws");
    std::fs::create_dir_all(&home).expect("home");
    std::fs::create_dir_all(workspace.join("secrets")).expect("secrets");
    std::fs::write(
        home.join("config.toml"),
        "[tools]\nrestricted_paths = [\"secrets/*\"]\n",
    )
    .expect("config");
    let prev = std::env::var_os("HORON_HOME");
    crate::env::set_var("HORON_HOME", &home);
    crate::config::invalidate_config_cache();
    struct Restore(Option<std::ffi::OsString>);
    impl Drop for Restore {
        fn drop(&mut self) {
            match self.0.take() {
                Some(val) => crate::env::set_var("HORON_HOME", val),
                None => crate::env::remove_var("HORON_HOME"),
            }
            crate::config::invalidate_config_cache();
        }
    }
    let _restore = Restore(prev);

    let base = canonical(&workspace).expect("base");
    let secret = base.join("secrets/auth.py");
    let public = base.join("app.py");
    std::fs::write(&secret, "SECRET = 'TOP_SECRET_DEBUG_999'\n").expect("secret");
    std::fs::write(&public, "VALUE = 'PUBLIC_OK'\n").expect("public");
    let ctx = context("debug-restricted-src", &base);

    assert_eq!(source(Some(&secret), 1, &base, &ctx), "");
    assert!(source(Some(&public), 1, &base, &ctx).contains("PUBLIC_OK"));

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("rt");
    let err = rt
        .block_on(DebugTool.execute(json!({"action": "stop", "bogus_key": 1}), ctx))
        .expect_err("unknown field must be rejected");
    assert!(err.to_string().contains("unknown field"), "{err}");
}

const PROGRAM: &str = "\
import os, sys
def total(items):
    n = 0
    for i in items:
        n += i
    return n
print(total([1, 2, 3]))
sys.exit(3)
";

/// The CI step that sets the variable installs debugpy first.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_shows_the_place_the_variables_and_the_callers() {
    if std::env::var_os("HORON_TEST_DEBUGPY").is_none() {
        eprintln!("skipped: HORON_TEST_DEBUGPY is not set");
        return;
    }
    let folder = tempfile::tempdir().expect("a folder");
    std::fs::write(folder.path().join("a.py"), PROGRAM).expect("the program");
    let ctx = context("debug-python", folder.path());

    let input = json!({"action": "start", "program": "a.py", "breakpoints": ["a.py:5 if i == 2"]});
    let told = call(&ctx, input).await;
    assert!(told.starts_with("debugpy runs "), "{told}");
    assert!(told.contains("Stopped: breakpoint at a.py:5 in total\n"), "{told}");
    assert!(told.contains(">    5          n += i\n"), "{told}");
    assert!(told.contains("\n  n: int = 1\n"), "{told}");
    assert!(told.contains("Called from:\n  a.py:7 in <module>"), "{told}");
    assert!(crate::session_processes::has_processes("debug-python"));

    let told = call(&ctx, json!({"action": "evaluate", "expression": "n + i"})).await;
    assert!(told.starts_with("n + i: int = 3"), "{told}");
    let told = call(&ctx, json!({"action": "breakpoints", "remove": ["a.py:5"]})).await;
    assert_eq!(told, "0 set, 1 removed.");
    let told = call(&ctx, json!({"action": "step", "step": "out"})).await;
    assert!(told.contains("Stopped: step at a.py:7 in <module>"), "{told}");

    let told = call(&ctx, json!({"action": "continue"})).await;
    assert!(told.starts_with("The program ended with exit code 3."), "{told}");
    assert!(told.contains("It printed:\n6"), "{told}");
    assert!(!crate::session_processes::has_processes("debug-python"));
    let told = call(&ctx, json!({"action": "stack"})).await;
    assert!(told.contains("nothing is being debugged"), "{told}");
}

/// Closing the session ends the program with it.
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_session_leaves_no_program_behind() {
    if std::env::var_os("HORON_TEST_DEBUGPY").is_none() {
        eprintln!("skipped: HORON_TEST_DEBUGPY is not set");
        return;
    }
    let folder = tempfile::tempdir().expect("a folder");
    let program = "import os, time\nprint(os.getpid(), flush=True)\ntime.sleep(600)\n";
    std::fs::write(folder.path().join("a.py"), program).expect("the program");
    let ctx = context("debug-closed", folder.path());
    let told = call(&ctx, json!({"action": "start", "program": "a.py", "timeout_secs": 5})).await;
    assert!(told.contains("Still running."), "{told}");
    let pid: u32 = told
        .trim()
        .lines()
        .last()
        .and_then(|line| line.parse().ok())
        .expect("its pid");
    assert!(horon_agent_platform::is_process_running(pid));

    forget_session("debug-closed");
    for _ in 0..100 {
        if !horon_agent_platform::is_process_running(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("process {pid} outlived its session");
}
