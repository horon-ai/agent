
#[test]
fn test_history_event_decodes_without_compaction_mode_for_older_servers() -> Result<()> {
    let json = r#"{
            "type":"history",
            "id":1,
            "session_id":"ses_test_123",
            "messages":[],
            "provider_name":"openai",
            "provider_model":"gpt-5.4",
            "available_models":["gpt-5.4"],
            "connection_type":"websocket"
        }"#;
    let decoded = parse_event_json(json)?;
    let ServerEvent::History(history) = decoded else {
        return Err(anyhow!("wrong event type"));
    };
    let SessionHistory {
        provider_name,
        provider_model,
        available_models,
        connection_type,
        compaction_mode,
        agent_model_overrides,
        ..
    } = *history;
    assert_eq!(provider_name.as_deref(), Some("openai"));
    assert_eq!(provider_model.as_deref(), Some("gpt-5.4"));
    assert_eq!(available_models, vec!["gpt-5.4"]);
    assert_eq!(connection_type.as_deref(), Some("websocket"));
    assert_eq!(
        compaction_mode,
        horon_agent_config_types::CompactionMode::Reactive
    );
    assert!(agent_model_overrides.is_empty());
    Ok(())
}
