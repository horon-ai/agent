use super::ContentBlock;
use serde_json::json;

#[test]
fn a2ui_block_serializes_with_a2ui_tag_and_round_trips() {
    let block = ContentBlock::A2ui {
        envelopes: vec![json!({
            "version": "1.0",
            "createSurface": { "surfaceId": "panel_1" }
        })],
        fallback_text: Some("Panel opened".to_string()),
    };

    let raw = serde_json::to_value(&block).expect("serialize");
    assert_eq!(raw["type"], "a2ui");
    assert_eq!(raw["envelopes"][0]["createSurface"]["surfaceId"], "panel_1");
    assert_eq!(raw["fallback_text"], "Panel opened");

    let decoded: ContentBlock = serde_json::from_value(raw).expect("deserialize");
    assert_eq!(
        decoded.a2ui_text_card().as_deref(),
        Some("[A2UI surface: panel_1]\nPanel opened")
    );
}
