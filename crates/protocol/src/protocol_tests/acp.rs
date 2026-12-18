
#[test]
fn tool_permission_requested_round_trip() -> Result<()> {
    let event = ServerEvent::ToolPermissionRequested {
        request_id: "cb-perm-1".to_string(),
        tool_call_id: "call-7".to_string(),
        tool_name: "bash".to_string(),
        title: "bash: cargo test".to_string(),
        input: serde_json::json!({"command": "cargo test"}),
    };
    let json = encode_event(&event);
    assert!(json.contains("\"type\":\"tool_permission_requested\""));
    let decoded = parse_event_json(json.trim())?;
    let ServerEvent::ToolPermissionRequested {
        request_id,
        tool_call_id,
        tool_name,
        title,
        input,
    } = decoded
    else {
        return Err(anyhow!("expected ToolPermissionRequested event"));
    };
    assert_eq!(request_id, "cb-perm-1");
    assert_eq!(tool_call_id, "call-7");
    assert_eq!(tool_name, "bash");
    assert_eq!(title, "bash: cargo test");
    assert_eq!(input["command"], "cargo test");
    Ok(())
}
