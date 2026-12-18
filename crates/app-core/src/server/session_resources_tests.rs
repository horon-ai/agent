use horon_agent_harness_api::{RuntimeCommand, SessionResources};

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
