use super::*;

#[test]
fn run_report_provider_name_and_memory_export_privacy() {
    assert_eq!(run_report_provider_name(&OpenAISlotProvider, Some("mock")), "mock");
    assert_eq!(
        run_report_provider_name(&OpenAISlotProvider, Some("openai-compatible:mock")),
        "mock"
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let out = dir.path().join("mem.json");
    let mut entries = vec![memory::MemoryEntry::new(
        memory::MemoryCategory::Fact,
        "api_key=my_inline_secret_123456 {\"api_key\":\"json_secret_value_999\"}".to_string(),
    )];
    write_redacted_memory_export(&mut entries, &out).expect("export memories");
    let saved = std::fs::read_to_string(&out).expect("read export");
    assert!(!saved.contains("my_inline_secret_123456"), "{saved}");
    assert!(!saved.contains("json_secret_value_999"), "{saved}");
    assert!(
        horon_agent_platform::fs::is_private_file(&std::fs::symlink_metadata(&out).expect("meta")),
        "memory export file must stay owner-only"
    );
}

#[test]
fn ndjson_tool_input_preserves_interleaved_ids_and_unkeyed_shape() {
    let mut output = Vec::new();
    let mut state = NdjsonRunState::default();
    for (id, delta) in [
        (Some("first"), "{"),
        (Some("second"), "{"),
        (Some("first"), "}"),
        (Some("second"), "}"),
        (None, "{}"),
    ] {
        emit_ndjson_event(
            &mut output,
            &mut state,
            crate::protocol::ServerEvent::ToolInput {
                id: id.map(str::to_owned),
                delta: delta.to_owned(),
            },
        )
        .unwrap();
    }
    let lines: Vec<serde_json::Value> = std::str::from_utf8(&output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        lines,
        [
            serde_json::json!({"type": "tool_input", "id": "first", "delta": "{"}),
            serde_json::json!({"type": "tool_input", "id": "second", "delta": "{"}),
            serde_json::json!({"type": "tool_input", "id": "first", "delta": "}"}),
            serde_json::json!({"type": "tool_input", "id": "second", "delta": "}"}),
            serde_json::json!({"type": "tool_input", "delta": "{}"}),
        ]
    );
}
