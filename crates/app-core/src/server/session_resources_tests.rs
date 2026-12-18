use horon_agent_harness_api::{RuntimeCommand, SessionResources};

use super::*;
use crate::session_processes::{ToolProcessKind, register};

fn session(name: &str) -> String {
    format!("session-resources-test-{name}-{}", std::process::id())
}

#[test]
fn resources_lists_the_session_s_registered_tool_process() {
    let id = session("listed");
    let _ticket = register(&id, std::process::id(), ToolProcessKind::Bash, "cargo test");
    let (data, message) = lock_free(RuntimeCommand::Resources, &id, &[])
        .expect("resources is answered without the agent")
        .expect("a reading");
    let reply: SessionResources = serde_json::from_value(data).unwrap();
    assert_eq!(reply.processes.len(), 1);
    assert_eq!(reply.processes[0].kind, "bash");
    assert_eq!(reply.processes[0].label, "cargo test");
    assert_eq!(reply.processes[0].pid, std::process::id());
    assert!(reply.processes[0].memory_bytes > 0);
    assert!(reply.cpu_count.is_some_and(|cpus| cpus >= 1));
    assert!(message.starts_with("Tool"), "{message}");
    assert!(message.contains("bash") && message.contains("cargo test"), "{message}");
}

#[test]
fn resources_without_a_process_says_so() {
    let (data, message) = lock_free(RuntimeCommand::Resources, &session("empty"), &[])
        .unwrap()
        .unwrap();
    let reply: SessionResources = serde_json::from_value(data).unwrap();
    assert!(reply.processes.is_empty());
    assert_eq!(message, "No tool process of this session is running.");
}

#[test]
fn resources_refuses_arguments() {
    let error = lock_free(RuntimeCommand::Resources, &session("args"), &["now".to_string()])
        .unwrap()
        .unwrap_err();
    assert_eq!(error.to_string(), "This command accepts no arguments");
}

#[test]
fn resources_leaves_commands_that_need_the_agent_alone() {
    assert!(lock_free(RuntimeCommand::Context, &session("other"), &[]).is_none());
    assert!(lock_free(RuntimeCommand::Mcp, &session("other"), &[]).is_none());
}

#[test]
fn resources_renders_shares_with_one_decimal_and_binary_units() {
    let table = render(&SessionResources {
        cpu_count: Some(10),
        memory_total_bytes: Some(32 * 1024 * 1024 * 1024),
        processes: vec![horon_agent_harness_api::ToolProcessUsage {
            kind: "bash".into(),
            label: "cargo build".into(),
            pid: 1,
            process_count: 14,
            cpu_percent: Some(31.25),
            memory_bytes: 1_395_864_371,
            memory_percent: Some(4.1),
        }],
        unavailable: Vec::new(),
    });
    assert_eq!(
        table,
        "Tool           CPU     RAM             Processes  Command\n\
         bash         31.2%    4.1%   (1.3 GB)         14  cargo build\n\
         \n\
         Shares of the whole machine: 10 logical processors, 32.0 GB memory."
    );
}

#[test]
fn persona_is_answered_without_the_agent() {
    let _guard = crate::storage::lock_test_env();
    let previous = std::env::var_os("HORON_HOME");
    let home = tempfile::tempdir().unwrap();
    crate::env::set_var("HORON_HOME", home.path());
    crate::env::remove_var("HORON_AGENT_PERSONA");
    crate::config::Config::invalidate_cache();

    let reply = lock_free(RuntimeCommand::Persona, &session("persona"), &["status".to_string()]);

    match previous {
        Some(value) => crate::env::set_var("HORON_HOME", value),
        None => crate::env::remove_var("HORON_HOME"),
    }
    crate::config::Config::invalidate_cache();
    let (data, message) = reply
        .expect("persona is answered while a turn may hold the agent")
        .expect("a status");
    assert_eq!(data["active"], "horon");
    assert!(message.starts_with("Active persona: horon"), "{message}");
}
