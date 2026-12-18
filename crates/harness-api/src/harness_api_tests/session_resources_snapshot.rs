//! Wire shape of the `resources` runtime command and its reply.

use crate::{SessionResources, ToolProcessUsage};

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
