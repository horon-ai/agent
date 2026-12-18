//! Behavioral contract tests for the A2UI v1.0 harness API surface.

use crate::{
    A2uiSessionCapabilities, ApiEvent, ApiRequest, CAPABILITY_A2UI_V1, ClientFrame, ErrorCode, unsupported_reply,
};
use serde_json::json;

#[test]
fn configure_a2ui_and_a2ui_event_roundtrip_and_gating() {
    let caps = A2uiSessionCapabilities {
        version: crate::A2UI_VERSION_V1_0.into(),
        supported_catalog_ids: vec![crate::A2UI_BASIC_CATALOG_V1_0.into()],
        accepts_inline_catalogs: true,
    };
    let configure_on = ApiRequest::ConfigureA2ui {
        session_id: "s1".into(),
        capabilities: Some(caps),
    };
    let configure_off = ApiRequest::ConfigureA2ui {
        session_id: "s1".into(),
        capabilities: None,
    };
    let event_with_model = ApiRequest::A2uiEvent {
        session_id: "s1".into(),
        envelope: json!({
            "version": "v0.9",
            "action": { "name": "submit", "surfaceId": "main" }
        }),
        data_model: Some(json!({"count": 2})),
    };
    let event_plain = ApiRequest::A2uiEvent {
        session_id: "s1".into(),
        envelope: json!({
            "version": "v0.9",
            "error": { "code": "RENDER_FAILED", "surfaceId": "main", "message": "oops" }
        }),
        data_model: None,
    };

    for request in [&configure_on, &configure_off, &event_with_model, &event_plain] {
        assert_eq!(request.session_id(), Some("s1"));
        assert_eq!(request.required_capability(), Some(CAPABILITY_A2UI_V1));
        assert_eq!(request.missing_capability(&[]), Some(CAPABILITY_A2UI_V1));
        assert_eq!(request.missing_capability(&[CAPABILITY_A2UI_V1.into()]), None);
        let wire = serde_json::to_string(&ClientFrame::new(9, request.clone())).unwrap();
        let decoded: ClientFrame = serde_json::from_str(&wire).unwrap();
        assert_eq!(decoded.request, *request);
    }

    let plain_wire = serde_json::to_value(&event_plain).unwrap();
    assert!(plain_wire.get("data_model").is_none());

    let reply = unsupported_reply(9, CAPABILITY_A2UI_V1, "configure_a2ui");
    assert_eq!(reply.reply_to, Some(9));
    assert!(matches!(
        reply.event,
        ApiEvent::Error {
            code: ErrorCode::Unsupported,
            ..
        }
    ));
}
