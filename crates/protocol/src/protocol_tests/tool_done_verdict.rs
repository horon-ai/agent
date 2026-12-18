// Wire shape of `tool_done` once it carries the stored verdict (protocol
// 1.19). Additive: a call no layer judged writes the same bytes it did before
// the field existed, and a client that predates the field still decodes.

#[test]
fn tool_done_with_a_verdict_round_trips_the_wire_name() -> Result<()> {
    let event = ServerEvent::ToolDone {
        id: "call-1".to_string(),
        name: "bash".to_string(),
        output: "denied".to_string(),
        error: Some("denied".to_string()),
        verdict: Some(horon_agent_tool_types::ToolVerdict::Rejected),
    };
    assert_eq!(
        encode_event(&event),
        "{\"type\":\"tool_done\",\"id\":\"call-1\",\"name\":\"bash\",\"output\":\"denied\",\
         \"error\":\"denied\",\"verdict\":\"rejected\"}\n"
    );
    let ServerEvent::ToolDone { verdict, .. } = parse_event_json(encode_event(&event).trim())? else {
        return Err(anyhow!("expected ToolDone"));
    };
    assert_eq!(verdict, Some(horon_agent_tool_types::ToolVerdict::Rejected));
    Ok(())
}
