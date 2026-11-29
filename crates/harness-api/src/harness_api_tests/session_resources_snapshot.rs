//! Wire shape of the `resources` runtime command and its reply.

use crate::{RuntimeCommand, SessionResources, ToolProcessUsage};

#[test]
fn resources_command_is_named_resources_on_the_wire() {
    assert_eq!(serde_json::to_value(RuntimeCommand::Resources).unwrap(), "resources");
    assert_eq!(
        serde_json::from_value::<RuntimeCommand>(serde_json::json!("resources")).unwrap(),
        RuntimeCommand::Resources
    );
}

#[test]
fn resources_reply_round_trips_every_field() {
    let wire = serde_json::json!({
        "cpu_count": 8,
        "memory_total_bytes": 1024,
        "processes": [{
            "kind": "bash",
            "label": "cargo build",
            "pid": 41,
            "process_count": 2,
            "cpu_percent": 12.5,
            "memory_bytes": 256,
            "memory_percent": 25.0
        }],
        "unavailable": ["process_table"]
    });
    let reply: SessionResources = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(
        reply,
        SessionResources {
            cpu_count: Some(8),
            memory_total_bytes: Some(1024),
            processes: vec![ToolProcessUsage {
                kind: "bash".into(),
                label: "cargo build".into(),
                pid: 41,
                process_count: 2,
                cpu_percent: Some(12.5),
                memory_bytes: 256,
                memory_percent: Some(25.0),
            }],
            unavailable: vec!["process_table".into()],
        }
    );
    assert_eq!(serde_json::to_value(&reply).unwrap(), wire);
}

#[test]
fn resources_reply_leaves_unmeasured_shares_out_and_ignores_unknown_fields() {
    let reply: SessionResources = serde_json::from_value(serde_json::json!({
        "processes": [{
            "kind": "future_tool",
            "label": "x",
            "pid": 7,
            "process_count": 1,
            "memory_bytes": 0,
            "added_later": true
        }],
        "also_added_later": 1
    }))
    .unwrap();
    assert_eq!(reply.cpu_count, None);
    assert_eq!(reply.processes[0].kind, "future_tool");
    assert_eq!(reply.processes[0].cpu_percent, None);
    assert_eq!(reply.processes[0].memory_percent, None);
    assert_eq!(
        serde_json::to_value(&reply).unwrap(),
        serde_json::json!({"processes": [{"kind": "future_tool", "label": "x", "pid": 7, "process_count": 1, "memory_bytes": 0}]})
    );
}
