use super::{Request, decode_request};
use anyhow::Result;
use horon_agent_tool_types::a2ui::A2uiSessionCapabilities;
use serde_json::json;

#[test]
fn configure_a2ui_and_a2ui_event_requests_roundtrip() -> Result<()> {
    let cfg = Request::ConfigureA2ui {
        id: 10,
        capabilities: Some(A2uiSessionCapabilities::default()),
    };
    assert_eq!(cfg.id(), 10);
    let raw_cfg = serde_json::to_string(&cfg)?;
    assert!(raw_cfg.contains("\"type\":\"configure_a2ui\""));
    assert!(matches!(
        decode_request(&raw_cfg)?,
        Request::ConfigureA2ui {
            id: 10,
            capabilities: Some(_)
        }
    ));

    let evt = Request::A2uiEvent {
        id: 11,
        envelope: json!({
            "version": "1.0",
            "action": {
                "name": "submit",
                "surfaceId": "s1",
                "sourceComponentId": "btn1"
            }
        }),
        data_model: Some(json!({ "surfaces": { "s1": { "ok": true } } })),
    };
    assert_eq!(evt.id(), 11);
    let raw_evt = serde_json::to_string(&evt)?;
    assert!(raw_evt.contains("\"type\":\"a2ui_event\""));
    let Request::A2uiEvent {
        id,
        envelope,
        data_model,
    } = decode_request(&raw_evt)?
    else {
        anyhow::bail!("expected A2uiEvent");
    };
    assert_eq!(id, 11);
    assert_eq!(envelope["action"]["name"], "submit");
    assert_eq!(data_model.unwrap()["surfaces"]["s1"]["ok"], true);
    Ok(())
}
