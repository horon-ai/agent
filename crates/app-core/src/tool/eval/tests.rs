use super::{NAME, forget_session, release_idle_kernel};
use crate::message::{Message, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::tool::{Registry, ToolContext, ToolExecutionMode, ToolOutput, ToolVerdict};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

struct OfflineProvider;

#[async_trait]
impl Provider for OfflineProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        anyhow::bail!("unexpected provider request in eval test")
    }

    fn name(&self) -> &str {
        "offline"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self)
    }
}

struct Home {
    dir: tempfile::TempDir,
    original: Option<OsString>,
    cwd: PathBuf,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temporary Horon home");
        let cwd = dir.path().join("workspace");
        std::fs::create_dir(&cwd).expect("create test workspace");
        let original = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", dir.path());
        crate::config::invalidate_config_cache();
        Self { dir, original, cwd }
    }

    fn config(&self, tools: &str) {
        std::fs::write(self.dir.path().join("config.toml"), format!("[tools]\n{tools}\n")).expect("write test config");
        crate::config::invalidate_config_cache();
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        if let Some(value) = self.original.take() {
            crate::env::set_var("HORON_HOME", value);
        } else {
            crate::env::remove_var("HORON_HOME");
        }
        crate::config::invalidate_config_cache();
    }
}

struct TestSession {
    cwd: PathBuf,
    id: &'static str,
}

impl TestSession {
    fn new(id: &'static str, cwd: &Path) -> Self {
        Self {
            cwd: cwd.to_path_buf(),
            id,
        }
    }

    fn context(&self, call: &str) -> ToolContext {
        ToolContext {
            session_id: self.id.to_owned(),
            message_id: "eval-test".to_owned(),
            tool_call_id: call.to_owned(),
            working_dir: Some(self.cwd.clone()),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: ToolExecutionMode::Direct,
        }
    }

    async fn request(&self, registry: &Registry, input: Value) -> String {
        let refusal = registry
            .execute(NAME, input, self.context("request"))
            .await
            .expect_err("eval asks under this approval mode")
            .to_string();
        assert!(refusal.contains("needs approval before it runs"), "{refusal}");
        refusal
            .split_once("Request ")
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .expect("queued request ID in refusal")
            .to_owned()
    }

    /// A cell under the default `yolo` mode, which runs it without asking.
    async fn approved(&self, registry: &Registry, input: Value) -> ToolOutput {
        registry
            .execute(NAME, input, self.context("approved"))
            .await
            .expect("eval runs under the default approval mode")
    }

    /// A cell under a mode that asks: the request is answered yes, then the
    /// same call runs.
    async fn approved_after_asking(&self, registry: &Registry, input: Value) -> ToolOutput {
        let request = self.request(registry, input.clone()).await;
        crate::safety::record_permission_via_file(&request, true, "api_client", None).expect("approve this cell");
        registry
            .execute(NAME, input, self.context("approved"))
            .await
            .expect("call approved eval")
    }
}

impl Drop for TestSession {
    fn drop(&mut self) {
        crate::plan_mode::clear_state(self.id);
        forget_session(self.id);
    }
}
fn isolated(test: impl AsyncFnOnce(&Home)) {
    let _env = crate::storage::lock_test_env();
    let home = Home::new();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("create Tokio runtime");
    runtime.block_on(test(&home));
}

#[test]
fn eval_opt_in_follows_profile_and_disabled_tools() {
    isolated(async |home| {
        for (tools, available) in [
            ("profile = 'full'", true),
            ("profile = 'full'\neval = false", false),
            ("profile = 'core'", true),
            ("profile = 'core'\neval = false", false),
            ("profile = 'acp'", false),
            ("profile = 'none'", false),
            ("enabled = ['eval']", true),
            ("profile = 'full'\ndisabled = ['eval']", false),
        ] {
            home.config(tools);
            let registry = Registry::new(Arc::new(OfflineProvider)).await;
            let selection = crate::config::config().tools.selection();
            let definitions = registry
                .definitions_filtered(selection.allowed_tools.as_ref(), &selection.disabled_tools)
                .await;
            assert_eq!(definitions.iter().any(|tool| tool.name == NAME), available, "{tools}");
        }
        home.config("profile = 'full'\neval = true");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let session = TestSession::new("eval-restricted-session", &home.cwd);
        let _policy =
            crate::tool::register_session_tool_policy(session.id, Some(["read".into()].into()), Default::default());
        let denied = registry
            .execute(NAME, json!({"code": "print(42)"}), session.context("restricted"))
            .await;
        assert!(
            denied
                .expect_err("session allow-list excludes eval")
                .to_string()
                .contains("not allowed")
        );
    });
}

#[test]
fn eval_follows_the_approval_mode_like_a_shell_command() {
    isolated(async |home| {
        for (mode, id) in [("yolo", "eval-yolo"), ("off", "eval-off")] {
            home.config(&format!("profile = 'full'\napproval_mode = '{mode}'"));
            let registry = Registry::new(Arc::new(OfflineProvider)).await;
            let session = TestSession::new(id, &home.cwd);
            let output = registry
                .execute(NAME, json!({"code": "print('ran')"}), session.context("run"))
                .await
                .expect("a permissive mode runs the cell without asking");
            assert_eq!(output.output, "ran\n", "{mode}");
        }

        home.config("profile = 'full'\napproval_mode = 'all'");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let session = TestSession::new("eval-all", &home.cwd);
        let input = json!({"code": "from pathlib import Path\nPath('side-effect').write_text('ran')"});
        let request = session.request(&registry, input.clone()).await;
        assert!(!home.cwd.join("side-effect").exists());
        crate::safety::record_permission_via_file(&request, false, "api_client", None).expect("deny the cell");
        let denied = registry
            .execute(NAME, input, session.context("retry"))
            .await
            .expect_err("denied cell stays denied");
        assert!(denied.to_string().contains("answered no"), "{denied:#}");
        assert!(!home.cwd.join("side-effect").exists());

        crate::plan_mode::set_state(session.id, crate::plan_mode::PlanState::Planning);
        let blocked = registry
            .execute(
                NAME,
                json!({"code": "print('must not run')"}),
                session.context("plan-mode"),
            )
            .await
            .expect_err("eval has a plan-mode barrier");
        assert!(blocked.to_string().to_lowercase().contains("plan"), "{blocked:#}");
    });
}

#[test]
fn eval_retains_state_until_reset_or_idle_reclamation() {
    isolated(async |home| {
        home.config("profile = 'full'\neval = true");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let first = TestSession::new("eval-state-1", &home.cwd);
        let second = TestSession::new("eval-state-2", &home.cwd);
        first.approved(&registry, json!({"code": "counter = 17"})).await;
        let same = first.approved(&registry, json!({"code": "counter + 4"})).await;
        assert_eq!(same.output, "21\n");
        let other = second
            .approved(&registry, json!({"code": "'counter' in globals()"}))
            .await;
        assert_eq!(other.output, "False\n");
        let reset = first
            .approved(
                &registry,
                json!({"code": "print('counter' in globals())\ncounter = 42", "reset": true}),
            )
            .await;
        assert!(
            reset.output.contains("previous state is unavailable"),
            "{}",
            reset.output
        );
        assert!(reset.output.ends_with("False\n"), "{}", reset.output);
        release_idle_kernel(first.id);
        let idle = first
            .approved(&registry, json!({"code": "'counter' in globals()"}))
            .await;
        assert!(idle.output.contains("previous state is unavailable"), "{}", idle.output);
        assert!(idle.output.ends_with("False\n"), "{}", idle.output);
    });
}

#[test]
fn eval_kernel_counts_toward_its_session_resources_while_it_lives() {
    isolated(async |home| {
        home.config("profile = 'full'\neval = true");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let session = TestSession::new("eval-resources", &home.cwd);
        session.approved(&registry, json!({"code": "x = 1"})).await;
        let rows = crate::session_processes::snapshot(session.id).processes;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].kind, crate::session_processes::ToolProcessKind::Eval);
        assert_eq!(rows[0].label, "python kernel");
        assert!(rows[0].memory_bytes > 0);
        assert!(
            crate::session_processes::snapshot("eval-resources-other")
                .processes
                .is_empty()
        );

        release_idle_kernel(session.id);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while crate::session_processes::has_processes(session.id) && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            crate::session_processes::snapshot(session.id).processes.is_empty(),
            "a released kernel is no longer counted"
        );
    });
}

#[test]
fn eval_cells_see_the_scratch_folder_bash_commands_get() {
    isolated(async |home| {
        home.config("profile = 'full'\neval = true");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let session = TestSession::new("eval-scratch", &home.cwd);
        let output = session
            .approved(
                &registry,
                json!({"code": "import os\nprint(os.environ.get('HORON_AGENT_SCRATCH_DIR'))"}),
            )
            .await;
        let expected = home.dir.path().join("scratch");
        assert_eq!(output.output, format!("{}\n", expected.display()));
    });
}

#[test]
fn eval_bounds_inline_output_and_keeps_a_session_artifact() {
    isolated(async |home| {
        home.config("profile = 'full'\neval = true\nsecrets_mode = 'obfuscate'");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let first = TestSession::new("eval-artifact-1", &home.cwd);
        let second = TestSession::new("eval-artifact-2", &home.cwd);
        let _vault = crate::secrets::register_session_vault(first.id);
        let secret = concat!("sk-", "proj-", "abcdefghijklmnopqrstuvwxyz012345");
        let result = first
            .approved(&registry, json!({"code": format!("import os\nprint(os.getenv('HORON_HOME', 'not-inherited'))\nprint('x' * 50000)\nprint('only-in-the-middle')\nprint('OPENAI_API_KEY={secret}')\nprint('y' * 50000)")}))
            .await;
        assert_eq!(result.verdict, Some(ToolVerdict::Truncated));
        assert!(result.output.len() <= 50 * 1024);
        assert!(result.output.starts_with("not-inherited\n"));
        assert!(!result.output.contains("only-in-the-middle"));
        let id = result.output.split_once("artifact://").expect("artifact pointer").1;
        let id = id.split(|c: char| !c.is_ascii_digit()).next().expect("artifact id");
        let request = json!({"file_path": format!("artifact://{id}"), "start_line": 3, "end_line": 4});
        let retained = registry
            .execute("read", request.clone(), first.context("read-own"))
            .await
            .expect("read retained output");
        assert!(retained.output.contains("only-in-the-middle"), "{}", retained.output);
        assert!(
            !retained.output.contains(secret),
            "artifact contained the synthetic key"
        );
        assert!(retained.output.contains("«SECRET:"), "{}", retained.output);
        let other = registry.execute("read", request, second.context("read-other")).await;
        assert!(other.is_err() || other.is_ok_and(|output| !output.output.contains("only-in-the-middle")));
    });
}

#[test]
fn eval_timeout_stops_the_process_and_its_child() {
    isolated(async |home| {
        home.config("profile = 'full'\neval = true");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let session = TestSession::new("eval-timeout", &home.cwd);
        let timed_out = session.approved(&registry, json!({
            "timeout": 3,
            "code": "import os, subprocess, sys, time\nfrom pathlib import Path\nchild = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])\nPath('pids').write_text(f'{os.getpid()} {child.pid}')\nmarker = 9\ntime.sleep(60)"
        })).await;
        assert_eq!(timed_out.verdict, Some(ToolVerdict::Interrupted));
        assert!(timed_out.output.contains("timed out after 3s"));
        let recovered = session
            .approved(&registry, json!({"code": "'marker' in globals()"}))
            .await;
        assert!(recovered.output.ends_with("False\n"), "{}", recovered.output);
        let pids = std::fs::read_to_string(home.cwd.join("pids")).expect("cell and child started before timeout");
        let pids: Vec<u32> = pids
            .split_whitespace()
            .map(|pid| pid.parse().expect("valid PID"))
            .collect();
        assert_eq!(pids.len(), 2);
        tokio::time::timeout(Duration::from_secs(5), async {
            while pids.iter().any(|&pid| horon_agent_platform::is_process_running(pid)) {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the previous Python process and its child are gone");
    });
}

#[test]
fn eval_aborted_call_cleans_up_before_the_next_cell() {
    isolated(async |home| {
        home.config("profile = 'full'\neval = true");
        let registry = Arc::new(Registry::new(Arc::new(OfflineProvider)).await);
        let session = TestSession::new("eval-cancel", &home.cwd);
        let input = json!({"code": "import os, time\nfrom pathlib import Path\nPath('ready').write_text(str(os.getpid()))\nmarker = 9\ntime.sleep(60)"});
        let parent = Arc::clone(&registry);
        let ctx = session.context("aborted");
        let task = tokio::spawn(async move { parent.execute(NAME, input, ctx).await });
        let ready = home.cwd.join("ready");
        let pid = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(pid) =
                    std::fs::read_to_string(&ready).and_then(|text| text.parse::<u32>().map_err(std::io::Error::other))
                {
                    break pid;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("running cell announces its PID");
        task.abort();
        assert!(task.await.expect_err("cell was aborted").is_cancelled());
        let result = session
            .approved(&registry, json!({"code": "'marker' in globals()"}))
            .await;
        assert!(result.output.ends_with("False\n"), "{}", result.output);
        tokio::time::timeout(Duration::from_secs(5), async {
            while horon_agent_platform::is_process_running(pid) {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the aborted Python process is gone");
    });
}

#[test]
fn eval_oversized_cell_preserves_previous_state() {
    isolated(async |home| {
        home.config("profile = 'full'\neval = true");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let session = TestSession::new("eval-size", &home.cwd);
        session.approved(&registry, json!({"code": "saved = 23"})).await;
        let input = json!({"code": "\\".repeat(140_000)});
        let error = registry
            .execute(NAME, input, session.context("oversized"))
            .await
            .expect_err("reject oversized cell");
        assert!(error.to_string().contains("256 KiB"));
        let result = session.approved(&registry, json!({"code": "saved"})).await;
        assert_eq!(result.output, "23\n");
    });
}

#[test]
fn eval_accepts_model_tool_arguments() {
    isolated(async |home| {
        home.config("profile = 'full'\neval = true");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let session = TestSession::new("eval-model-arguments", &home.cwd);
        let output = session
            .approved(
                &registry,
                json!({
                    "code": "print(37)",
                    "intent": "Show the value",
                    "accept_large_output": null,
                    "reset": null,
                    "timeout": null
                }),
            )
            .await;
        assert_eq!(output.output, "37\n");
    });
}

#[test]
fn eval_bridge_reads_and_runs_shell_through_the_registry() {
    isolated(async |home| {
        home.config(
            "profile = 'full'\neval = true\n[[tools.bash_patterns]]\npattern = 'echo bridge-denied'\napproval = 'deny'",
        );
        std::fs::write(home.cwd.join("bridge.txt"), "hello from the scoped file\n").expect("write fixture");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let session = TestSession::new("eval-tool-access", &home.cwd);
        let output = session
            .approved(
                &registry,
                json!({"code": r#"
text = await tool.read(file_path='bridge.txt')
print('read verified' if 'hello from the scoped file' in text else text)
shell = await tool.bash(command='echo bridge-allowed')
print('shell verified' if any(line.strip() == 'bridge-allowed' for line in shell.splitlines()) else shell)
try:
    await tool.bash(command='echo bridge-denied')
except RuntimeError as error:
    print('deny verified' if "bash pattern 'echo bridge-denied'" in str(error) else error)
"#}),
            )
            .await;
        assert_eq!(output.output, "read verified\nshell verified\ndeny verified\n");
    });
}

#[test]
fn eval_bridge_requires_separate_approval_for_a_shell_call() {
    isolated(async |home| {
        home.config("profile = 'full'\neval = true\napproval_mode = 'all'");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let session = TestSession::new("eval-tool-approval", &home.cwd);
        let output = session
            .approved_after_asking(
                &registry,
                json!({"code": r#"
try:
    await tool.bash(command='echo side-effect > bridge-approval.txt')
except RuntimeError as error:
    print('approval queued' if 'needs approval before it runs' in str(error) else error)
"#}),
            )
            .await;
        assert_eq!(output.output, "approval queued\n");
        assert!(!home.cwd.join("bridge-approval.txt").exists());
    });
}

#[test]
fn eval_bridge_refuses_off_tools_dispatchers_and_background_shell() {
    isolated(async |home| {
        home.config("profile = 'full'\neval = true\n[tools.load_mode]\nread = 'off'");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let session = TestSession::new("eval-tool-policy", &home.cwd);
        let output = session
            .approved(
                &registry,
                json!({"code": r#"
for call in [tool.read(file_path='no-access'), tool.eval(code='42'), tool.toolbox(action='list'),
             tool.bash(command='echo unexpected', run_in_background=True)]:
    try:
        await call
    except RuntimeError as error:
        print(error)
"#}),
            )
            .await;
        assert_eq!(
            output.output,
            concat!(
                "Tool 'read' is not available in this session.\n",
                "Tool 'eval' cannot be called from a Python cell.\n",
                "Tool 'toolbox' cannot be called from a Python cell.\n",
                "Python tool calls cannot start background shell commands or services\n",
            )
        );
    });
}

#[test]
fn eval_bridge_limits_calls_and_keeps_the_next_cell_usable() {
    isolated(async |home| {
        home.config("profile = 'full'\neval = true");
        std::fs::write(home.cwd.join("small.txt"), "bridge fixture contents\n").expect("write fixture");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let session = TestSession::new("eval-tool-limit", &home.cwd);
        let output = session
            .approved(
                &registry,
                json!({"code": r#"
count = 0
try:
    for _ in range(65):
        await tool.read(file_path='small.txt')
        count += 1
except RuntimeError as error:
    print(count, error)
"#}),
            )
            .await;
        assert_eq!(output.output, "64 Python eval allows at most 64 tool calls per cell\n");
        let direct = registry
            .execute(
                "read",
                json!({"file_path": "small.txt"}),
                session.context("direct-read"),
            )
            .await
            .expect("read from the model context");
        assert!(direct.output.contains("bridge fixture contents"), "{}", direct.output);
        let next = session
            .approved(
                &registry,
                json!({"code": r#"
text = await tool.read(file_path='small.txt')
print('read verified' if 'bridge fixture contents' in text else text)
"#}),
            )
            .await;
        assert_eq!(next.output, "read verified\n");
    });
}

#[test]
fn eval_bridge_timeout_stops_running_shell() {
    isolated(async |home| {
        home.config("profile = 'full'\neval = true");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let session = TestSession::new("eval-tool-timeout", &home.cwd);
        let output = session.approved(&registry, json!({"timeout": 5, "code": r#"
import sys
command = f'''"{sys.executable}" -c "import os, time; open('bridge-pid', 'w').write(str(os.getpid())); time.sleep(60)"'''
await tool.bash(command=command)
"#})).await;
        assert_eq!(output.verdict, Some(ToolVerdict::Interrupted));
        assert!(output.output.contains("timed out after 5s"), "{}", output.output);
        let pid: u32 = std::fs::read_to_string(home.cwd.join("bridge-pid"))
            .expect("the child of the bridge shell started")
            .parse()
            .expect("valid pid");
        tokio::time::timeout(Duration::from_secs(5), async {
            while horon_agent_platform::is_process_running(pid) {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the bridge shell's child was stopped");

        if horon_agent_platform::process::process_groups_supported() {
            let output = session
                .approved(
                    &registry,
                    json!({"code": r#"
await tool.bash(command='sleep 60 >/dev/null 2>&1 & echo $! > bridge-finished-pid')
print('shell returned')
"#}),
                )
                .await;
            assert!(output.output.ends_with("shell returned\n"), "{}", output.output);
            let descendant: u32 = std::fs::read_to_string(home.cwd.join("bridge-finished-pid"))
                .expect("shell wrote the descendant PID")
                .trim()
                .parse()
                .expect("valid pid");
            tokio::time::timeout(Duration::from_secs(5), async {
                // Linux can keep an exited orphan's PID until init reaps it.
                // Check whether the child can still execute, not just whether
                // the kernel still has a process table entry for it.
                loop {
                    let status = tokio::process::Command::new("ps")
                        .args(["-o", "stat=", "-p", &descendant.to_string()])
                        .output()
                        .await
                        .expect("read descendant process status");
                    let state = String::from_utf8_lossy(&status.stdout);
                    let state = state.trim();
                    if state.starts_with('Z') || (status.status.code() == Some(1) && state.is_empty()) {
                        break;
                    }
                    assert!(status.status.success() && !state.is_empty(), "{status:?}");
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("the shell's group was stopped after its leader exited");
        }
    });
}

#[test]
fn eval_frame_deserialize_validation_and_field_order() {
    use super::host::Frame;

    let reordered: Frame = serde_json::from_str(r#"{"text":"hi","id":7,"type":"stdout"}"#).expect("reordered");
    assert!(matches!(reordered, Frame::Stdout { id: 7, ref text } if text == "hi"));

    let no_id_err: Frame = serde_json::from_str(r#"{"type":"error","text":"boom"}"#).expect("error without id");
    assert!(matches!(no_id_err, Frame::Error { id: None, ref text } if text == "boom"));

    let null_id_err: Frame = serde_json::from_str(r#"{"type":"error","id":null,"text":"boom"}"#).expect("null id");
    assert!(matches!(null_id_err, Frame::Error { id: None, ref text } if text == "boom"));

    for bad in [
        r#"{"type":"stdout","id":1,"text":"hi","extra":1}"#,
        r#"{"type":"stdout","id":1,"text":"hi","ok":true}"#,
        r#"{"type":"stdout","id":1,"id":2,"text":"hi"}"#,
        r#"{"type":"stdout","id":null,"text":"hi"}"#,
        r#"{"type":"done","id":1}"#,
        r#"{"id":1,"text":"hi"}"#,
        r#"{"type":"unknown","id":1}"#,
    ] {
        assert!(serde_json::from_str::<Frame>(bad).is_err(), "expected error for {bad}");
    }
}

#[test]
fn find_python_sync_refuses_excluded_dir_and_symlink_into_it() {
    let temp = tempfile::tempdir().expect("temp dir");
    let root = temp.path().canonicalize().expect("canonical root");
    let cwd = root.join("workspace");
    let cwd_bin = cwd.join("bin");
    let link_bin = root.join("link_bin");
    let outside_bin = root.join("outside_bin");
    for dir in [&cwd_bin, &link_bin, &outside_bin] {
        std::fs::create_dir_all(dir).expect("create bin dir");
    }

    let make_exec = |path: &Path| {
        std::fs::write(path, "#!/bin/sh\nexit 0\n").expect("write stub");
        horon_agent_platform::set_permissions_executable(path).expect("chmod stub");
    };
    let bin_name = format!("python3{}", std::env::consts::EXE_SUFFIX);
    let inside_py = cwd_bin.join(&bin_name);
    let outside_py = outside_bin.join(&bin_name);
    make_exec(&inside_py);
    make_exec(&outside_py);
    let link_created = horon_agent_platform::fs::symlink_file(&inside_py, &link_bin.join(&bin_name)).is_ok();

    let blocked_dirs: Vec<&PathBuf> = if link_created {
        vec![&cwd_bin, &link_bin]
    } else {
        vec![&cwd_bin]
    };
    let blocked_only = std::env::join_paths(&blocked_dirs).expect("join blocked PATH");
    assert!(
        super::host::find_python_sync(Some(&cwd), &blocked_only).is_err(),
        "both a Python binary inside cwd and a symlink pointing into cwd must be refused"
    );

    let mut fallback_dirs = blocked_dirs;
    fallback_dirs.push(&outside_bin);
    let with_fallback = std::env::join_paths(&fallback_dirs).expect("join fallback PATH");
    assert_eq!(
        super::host::find_python_sync(Some(&cwd), &with_fallback).expect("find Python outside cwd"),
        outside_py
    );

    let outside_only = std::env::join_paths([&outside_bin]).expect("join outside PATH");
    assert_eq!(
        super::host::find_python_sync(None, &outside_only).expect("find Python without exclusion"),
        outside_py
    );
}

#[test]
fn eval_fresh_preserves_retained_pid_and_state() {
    isolated(async |home| {
        home.config("profile = 'full'\neval = true");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let session = TestSession::new("eval-fresh", &home.cwd);
        let original = session
            .approved(
                &registry,
                json!({
                    "code": "import os\nretained = 17\nprint(os.getpid())"
                }),
            )
            .await;
        for _ in 0..2 {
            let fresh = session
                .approved(
                    &registry,
                    json!({
                        "code": "import os\nprint('retained' in globals())\nprint(os.getpid())\nretained = 42",
                        "fresh": true
                    }),
                )
                .await;
            let (found, pid) = fresh.output.split_once('\n').expect("disposable process output");
            assert_eq!(found, "False");
            assert_ne!(pid.trim(), original.output.trim());
        }
        let after = session
            .approved(&registry, json!({"code": "print(os.getpid())\nprint(retained)"}))
            .await;
        assert_eq!(after.output, format!("{}17\n", original.output));
    });
}

#[test]
fn eval_fresh_still_requires_approval_when_configured() {
    isolated(async |home| {
        home.config("profile = 'full'\napproval_mode = 'all'");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let session = TestSession::new("eval-fresh-denial", &home.cwd);
        let input = json!({"code": "from pathlib import Path\nPath('fresh-denied').write_text('ran')", "fresh": true});
        let request = session.request(&registry, input.clone()).await;
        assert!(!home.cwd.join("fresh-denied").exists());
        crate::safety::record_permission_via_file(&request, false, "api_client", None).expect("deny disposable cell");
        let denied = registry
            .execute(NAME, input, session.context("retry"))
            .await
            .expect_err("denied disposable cell must not run");
        assert!(denied.to_string().contains("answered no"), "{denied:#}");
        assert!(!home.cwd.join("fresh-denied").exists());
    });
}

#[test]
fn eval_fresh_timeout_and_abort_leave_retained_kernel_alive() {
    isolated(async |home| {
        home.config("profile = 'full'\neval = true");
        let registry = Arc::new(Registry::new(Arc::new(OfflineProvider)).await);
        let session = TestSession::new("eval-fresh-cleanup", &home.cwd);
        let original = session
            .approved(
                &registry,
                json!({"code": "import os\nretained = 17\nprint(os.getpid())"}),
            )
            .await;
        let run_sleep = |name: &str| {
            format!(
                "import os, time\nfrom pathlib import Path\nPath('{name}').write_text(str(os.getpid()))\ntime.sleep(60)"
            )
        };
        let timed = session
            .approved(
                &registry,
                json!({"code": run_sleep("timed"), "fresh": true, "timeout": 3}),
            )
            .await;
        assert_eq!(timed.verdict, Some(ToolVerdict::Interrupted));
        assert!(timed.output.contains("timed out after 3s"));
        let timed_pid = std::fs::read_to_string(home.cwd.join("timed"))
            .expect("timed disposable process published its PID")
            .parse::<u32>()
            .expect("valid timed PID");

        let input = json!({"code": run_sleep("aborted"), "fresh": true});
        let parent = Arc::clone(&registry);
        let ctx = session.context("aborted-fresh");
        let task = tokio::spawn(async move { parent.execute(NAME, input, ctx).await });
        let ready = home.cwd.join("aborted");
        let aborted_pid = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(pid) =
                    std::fs::read_to_string(&ready).and_then(|text| text.parse::<u32>().map_err(std::io::Error::other))
                {
                    break pid;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("running disposable cell announces its PID");
        task.abort();
        assert!(task.await.expect_err("disposable cell was aborted").is_cancelled());

        let fresh = session
            .approved(
                &registry,
                json!({"code": "print('retained' in globals())", "fresh": true}),
            )
            .await;
        assert_eq!(fresh.output, "False\n");
        let after = session
            .approved(&registry, json!({"code": "print(os.getpid())\nprint(retained)"}))
            .await;
        assert_eq!(after.output, format!("{}17\n", original.output));
        assert!(!horon_agent_platform::is_process_running(timed_pid));
        assert!(!horon_agent_platform::is_process_running(aborted_pid));
    });
}

#[test]
fn eval_fresh_waits_for_the_same_session_slot_as_retained_cells() {
    isolated(async |home| {
        home.config("profile = 'full'\neval = true");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let session = TestSession::new("eval-fresh-serialized", &home.cwd);
        session.approved(&registry, json!({"code": "saved = 17"})).await;

        let kernel = super::get_session(session.id);
        let held = kernel.slot.lock().await;
        let blocked = session
            .approved(
                &registry,
                json!({
                    "code": "from pathlib import Path\nPath('ran').touch()",
                    "fresh": true,
                    "timeout": 1,
                }),
            )
            .await;
        assert_eq!(blocked.verdict, Some(ToolVerdict::Interrupted));
        assert!(!home.cwd.join("ran").exists());
        drop(held);

        let kept = session.approved(&registry, json!({"code": "print(saved)"})).await;
        assert_eq!(kept.output, "17\n");
    });
}

#[test]
fn eval_fresh_null_and_reset_conflict_preserve_existing_state() {
    isolated(async |home| {
        home.config("profile = 'full'\neval = true");
        let registry = Registry::new(Arc::new(OfflineProvider)).await;
        let session = TestSession::new("eval-fresh-flags", &home.cwd);
        session.approved(&registry, json!({"code": "saved = 17"})).await;
        let null_option = session
            .approved(&registry, json!({"code": "saved", "fresh": null}))
            .await;
        assert_eq!(null_option.output, "17\n");
        let err = registry
            .execute(
                NAME,
                json!({"code": "saved = 42", "fresh": true, "reset": true}),
                session.context("conflicting-options"),
            )
            .await
            .expect_err("fresh plus reset must be rejected");
        assert!(err.to_string().contains("cannot be combined"), "{err:#}");
        let after = session.approved(&registry, json!({"code": "saved"})).await;
        assert_eq!(after.output, "17\n");
    });
}
