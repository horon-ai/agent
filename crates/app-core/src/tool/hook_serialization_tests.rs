//! Tests for serializing the hook invocations `Registry::execute` awaits.
//!
//! Three hooks are awaited inside `Registry::execute`: the input transformer
//! (`pre_tool_transform`), the `pre_tool` gate, and `post_tool_feedback`. All
//! three are serialized by `HOOK_SERIAL` so a concurrent tool group cannot run
//! the user's scripts at the same time. The transformer is included because it
//! rewrites the input the tool is about to receive. `post_tool` is an observer
//! dispatched through `dispatch_observer`, which spawns a detached child and
//! returns immediately, so it stays concurrent by contract and these tests pin
//! that behavior instead of changing it.
#![cfg(unix)]
#![allow(clippy::await_holding_lock)]

use super::{MockProvider, mcp_test_context};
use crate::provider::Provider;
use std::ffi::OsString;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Restores the hook environment when the test ends, so a failing assertion
/// cannot leak a hook configuration into the rest of the test binary.
struct HookEnvGuard {
    previous: Vec<(&'static str, Option<OsString>)>,
}

impl HookEnvGuard {
    fn install(pairs: &[(&'static str, String)]) -> Self {
        let mut previous = Vec::with_capacity(pairs.len());
        for (key, value) in pairs {
            previous.push((*key, std::env::var_os(key)));
            crate::env::set_var(key, value);
        }
        // horon-agent-base is compiled without cfg(test) here, so the config
        // cache only re-checks the environment on a short throttle; without
        // this the hook can stay invisible for the first calls.
        crate::config::invalidate_config_cache();
        Self { previous }
    }
}

impl Drop for HookEnvGuard {
    fn drop(&mut self) {
        for (key, previous) in self.previous.drain(..) {
            match previous {
                Some(value) => crate::env::set_var(key, value),
                None => crate::env::remove_var(key),
            }
        }
        crate::config::invalidate_config_cache();
    }
}

#[cfg(unix)]
fn write_script(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, body).expect("write hook script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod hook script");
    path
}

/// Five concurrent reads must produce five complete, non-interleaved
/// `post_tool_feedback` lines.
///
/// The script writes half a line, sleeps, then writes the other half. Without
/// serialization the five concurrent invocations all write their first half
/// before any second half lands, so the log interleaves and the line shape
/// assertion fails. The `sleep 0.05` is what makes that detectable rather than
/// luck.
#[cfg(unix)]
#[tokio::test]
async fn concurrent_reads_serialize_post_tool_feedback_hooks() {
    let _env_lock = crate::storage::lock_test_env();
    let dir = tempfile::tempdir().expect("temp dir");
    let log = dir.path().join("feedback.log");
    let script = write_script(
        dir.path(),
        "feedback.sh",
        &format!(
            "#!/bin/sh\n\
             cat >/dev/null\n\
             printf 'BEGIN %s ' \"$HORON_AGENT_HOOK_TOOL_CALL_ID\" >> '{log}'\n\
             sleep 0.05\n\
             printf 'END\\n' >> '{log}'\n\
             echo \"feedback $HORON_AGENT_HOOK_TOOL_CALL_ID\"\n",
            log = log.display()
        ),
    );
    let _hooks = HookEnvGuard::install(&[("HORON_AGENT_HOOK_POST_TOOL_FEEDBACK", script.display().to_string())]);

    let target = dir.path().join("prose.md");
    std::fs::write(&target, "hello\n").expect("write read target");

    let registry = Arc::new(crate::tool::Registry::new(Arc::new(MockProvider) as Arc<dyn Provider>).await);

    let calls = (0..5).map(|index| {
        let registry = registry.clone();
        let target = target.clone();
        let working_dir = dir.path().to_path_buf();
        async move {
            let mut ctx = mcp_test_context(&working_dir);
            ctx.tool_call_id = format!("call_serial_{index}");
            let result = registry
                .execute("read", serde_json::json!({"file_path": target}), ctx)
                .await;
            (index, result)
        }
    });
    let results = futures::future::join_all(calls).await;

    for (index, result) in &results {
        let output = result.as_ref().expect("read should succeed").output.clone();
        assert!(
            output.contains(&format!("feedback call_serial_{index}")),
            "call {index} did not receive its own feedback: {output}"
        );
    }

    let contents = std::fs::read_to_string(&log).expect("read feedback log");
    let lines: Vec<&str> = contents.lines().collect();
    assert_eq!(
        lines.len(),
        5,
        "expected five complete feedback lines, got {} in:\n{contents}",
        lines.len()
    );

    let mut seen: Vec<String> = Vec::new();
    for line in &lines {
        let id = line
            .strip_prefix("BEGIN ")
            .and_then(|rest| rest.strip_suffix(" END"))
            .unwrap_or_else(|| panic!("interleaved hook output line {line:?} in:\n{contents}"));
        assert!(
            id.starts_with("call_serial_"),
            "unexpected hook line {line:?} in:\n{contents}"
        );
        seen.push(id.to_string());
    }
    seen.sort();
    let expected: Vec<String> = (0..5).map(|index| format!("call_serial_{index}")).collect();
    assert_eq!(seen, expected, "each call must contribute exactly one line");
}

/// The `pre_tool` gate still blocks an ordered call: exit 2 becomes the tool
/// error and the tool body never runs.
#[cfg(unix)]
#[tokio::test]
async fn ordered_call_is_blocked_by_the_pre_tool_gate() {
    let _env_lock = crate::storage::lock_test_env();
    let dir = tempfile::tempdir().expect("temp dir");
    let script = write_script(
        dir.path(),
        "gate.sh",
        "#!/bin/sh\n\
         cat >/dev/null\n\
         case \"$HORON_AGENT_HOOK_TOOL_NAME\" in\n\
         \x20 write) echo 'writes are blocked here' >&2; exit 2 ;;\n\
         esac\n\
         exit 0\n",
    );
    let _hooks = HookEnvGuard::install(&[("HORON_AGENT_HOOK_PRE_TOOL", script.display().to_string())]);

    let registry = crate::tool::Registry::new(Arc::new(MockProvider) as Arc<dyn Provider>).await;
    let target = dir.path().join("blocked.txt");
    let mut ctx = mcp_test_context(dir.path());
    ctx.tool_call_id = "call_gate".to_string();

    let result = registry
        .execute(
            "write",
            serde_json::json!({"file_path": target.clone(), "content": "must not land"}),
            ctx,
        )
        .await;

    let error = result.expect_err("a pre_tool exit 2 must block the call").to_string();
    assert!(error.contains("blocked by pre_tool hook"), "{error}");
    assert!(error.contains("writes are blocked here"), "{error}");
    assert!(!target.exists(), "a blocked write must not touch the file");
}

/// Five concurrent calls must not overlap inside `transform_tool_input`.
///
/// The transformer MUTATES the tool input, so overlapping invocations would let
/// two rewrites interleave. The script records entry, sleeps, then records exit;
/// without serialization every invocation writes its entry before any exit
/// lands and the line shape assertion fails.
#[cfg(unix)]
#[tokio::test]
async fn concurrent_reads_serialize_the_input_transform_hook() {
    let _env_lock = crate::storage::lock_test_env();
    let dir = tempfile::tempdir().expect("temp dir");
    let log = dir.path().join("transform.log");
    let script = write_script(
        dir.path(),
        "transform.sh",
        &format!(
            "#!/bin/sh\n\
             payload=$(cat)\n\
             target=$(printf '%s' \"$payload\" | sed -n 's/.*\"file_path\":\"\\([^\"]*\\)\".*/\\1/p')\n\
             printf 'BEGIN %s ' \"$target\" >> '{log}'\n\
             sleep 0.05\n\
             printf 'END\\n' >> '{log}'\n\
             printf '%s' \"$payload\"\n",
            log = log.display()
        ),
    );
    let _hooks = HookEnvGuard::install(&[("HORON_AGENT_HOOK_PRE_TOOL_TRANSFORM", script.display().to_string())]);

    let registry = Arc::new(crate::tool::Registry::new(Arc::new(MockProvider) as Arc<dyn Provider>).await);
    let targets: Vec<std::path::PathBuf> = (0..5)
        .map(|index| {
            let target = dir.path().join(format!("transform-{index}.md"));
            std::fs::write(&target, "hello\n").expect("write read target");
            target
        })
        .collect();

    let calls = targets.iter().enumerate().map(|(index, target)| {
        let registry = registry.clone();
        let target = target.clone();
        let working_dir = dir.path().to_path_buf();
        async move {
            let mut ctx = mcp_test_context(&working_dir);
            ctx.tool_call_id = format!("call_transform_{index}");
            let result = registry
                .execute("read", serde_json::json!({"file_path": target}), ctx)
                .await;
            (index, result)
        }
    });
    let results = futures::future::join_all(calls).await;
    for (index, result) in &results {
        result
            .as_ref()
            .unwrap_or_else(|error| panic!("read {index} should succeed through the transformer: {error}"));
    }

    let contents = std::fs::read_to_string(&log).expect("read transform log");
    // Captured by default; `--nocapture` shows the recorded entry/exit order,
    // which is the evidence that no two invocations overlapped.
    println!("transform hook log:\n{contents}");
    let lines: Vec<&str> = contents.lines().collect();
    assert_eq!(
        lines.len(),
        5,
        "expected five complete transformer lines, got {} in:\n{contents}",
        lines.len()
    );

    let mut seen: Vec<String> = Vec::new();
    for line in &lines {
        let target = line
            .strip_prefix("BEGIN ")
            .and_then(|rest| rest.strip_suffix(" END"))
            .unwrap_or_else(|| panic!("overlapping transformer invocations: line {line:?} in:\n{contents}"));
        assert!(
            target.contains("transform-"),
            "unexpected transformer line {line:?} in:\n{contents}"
        );
        seen.push(target.to_string());
    }
    seen.sort();
    let mut expected: Vec<String> = targets.iter().map(|target| target.display().to_string()).collect();
    expected.sort();
    assert_eq!(seen, expected, "each call must transform exactly once");
}

/// `post_tool` stays detached: `Registry::execute` returns without waiting for
/// the observer script, and the script still runs to completion afterwards.
#[cfg(unix)]
#[tokio::test]
async fn post_tool_observer_stays_detached() {
    let _env_lock = crate::storage::lock_test_env();
    let dir = tempfile::tempdir().expect("temp dir");
    let log = dir.path().join("post_tool.log");
    let script = write_script(
        dir.path(),
        "observer.sh",
        &format!(
            "#!/bin/sh\n\
             cat >/dev/null\n\
             sleep 1\n\
             printf 'observed %s\\n' \"$HORON_AGENT_HOOK_TOOL_NAME\" >> '{log}'\n",
            log = log.display()
        ),
    );
    let _hooks = HookEnvGuard::install(&[("HORON_AGENT_HOOK_POST_TOOL", script.display().to_string())]);

    let target = dir.path().join("observed.md");
    std::fs::write(&target, "hello\n").expect("write read target");

    let registry = crate::tool::Registry::new(Arc::new(MockProvider) as Arc<dyn Provider>).await;
    let mut ctx = mcp_test_context(dir.path());
    ctx.tool_call_id = "call_detached".to_string();

    let started = Instant::now();
    let output = registry
        .execute("read", serde_json::json!({"file_path": target}), ctx)
        .await
        .expect("read should succeed")
        .output;
    let elapsed = started.elapsed();
    assert!(output.contains("hello"), "{output}");
    assert!(
        elapsed < Duration::from_millis(500),
        "post_tool must not block the call, but execute waited {elapsed:?} for a 1s observer"
    );
    assert!(
        !log.exists(),
        "the detached observer cannot have finished before execute returned"
    );

    // The child is detached, so there is no event to await; poll the artifact
    // it writes with a bounded deadline instead of sleeping a fixed guess.
    let deadline = Duration::from_secs(10);
    tokio::time::timeout(deadline, async {
        loop {
            let written = std::fs::read_to_string(&log)
                .map(|contents| contents.contains("observed read"))
                .unwrap_or(false);
            if written {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the detached post_tool observer should still write its line");
}
