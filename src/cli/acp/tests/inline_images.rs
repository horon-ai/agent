//! Image attachments in a user prompt: a prompt names each image with an
//! `[Image #k]` marker at the position the client sent it, and a replay puts
//! the image back at that position.

use super::*;
use crate::protocol::HistoryMessage;
use crate::session::RenderedImage;

fn prompt_text_and_images(blocks: Value, allow_audio: bool) -> (String, Vec<(String, String)>) {
    parse_prompt(&json!({ "prompt": blocks }), allow_audio).expect("prompt parses")
}

fn user_rows(text: &str) -> Vec<HistoryMessage> {
    serde_json::from_value(json!([{"role": "user", "content": text}])).expect("history rows")
}

fn user_images(count: usize) -> Vec<RenderedImage> {
    let images: Vec<Value> = (1..=count)
        .map(|k| {
            json!({"media_type": "image/png", "data": format!("IMG{k}"), "label": null,
                "source": {"kind": "user_input"}, "anchor": {"kind": "user_prompt", "ordinal": 0}})
        })
        .collect();
    serde_json::from_value(Value::Array(images)).expect("images")
}

fn text(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

fn image(k: usize) -> Value {
    json!({"type": "image", "mimeType": "image/png", "data": format!("IMG{k}")})
}

/// The content blocks of the one user prompt a v1 replay emits.
fn v1_blocks(stored: &str, image_count: usize) -> Vec<Value> {
    replay_updates(&user_rows(stored), &user_images(image_count), &MapperOptions::default())
        .into_iter()
        .map(|update| {
            assert_eq!(update["sessionUpdate"], "user_message_chunk", "{update}");
            update["content"].clone()
        })
        .collect()
}

/// The content blocks of the one user prompt a v2 replay emits.
fn v2_blocks(stored: &str, image_count: usize) -> Vec<Value> {
    let updates = v2::replay::replay_updates(&user_rows(stored), &user_images(image_count), Path::new("/"));
    assert_eq!(updates.len(), 1, "{updates:?}");
    updates[0]["content"].as_array().expect("content blocks").clone()
}

#[test]
fn prompt_places_the_image_marker_between_the_text_blocks() {
    let (text, images) = prompt_text_and_images(
        json!([
            {"type": "text", "text": "look"},
            {"type": "image", "mimeType": "image/png", "data": "abc"},
            {"type": "text", "text": "then"}
        ]),
        false,
    );
    assert_eq!(text, "look\n\n[Image #1]\n\nthen");
    assert_eq!(images, vec![("image/png".to_string(), "abc".to_string())]);
}

#[test]
fn prompt_marker_counts_the_image_position_not_the_audio_before_it() {
    let (text, images) = prompt_text_and_images(
        json!([
            {"type": "audio", "mimeType": "audio/wav", "data": "wav"},
            {"type": "image", "mimeType": "image/png", "data": "abc"}
        ]),
        true,
    );
    assert_eq!(text, "[Image #2]");
    assert_eq!(
        images,
        vec![
            ("audio/wav".to_string(), "wav".to_string()),
            ("image/png".to_string(), "abc".to_string())
        ]
    );
}

#[test]
fn replay_puts_each_image_at_its_marker() {
    let expected = vec![text("look"), image(1), text("then")];
    assert_eq!(v1_blocks("look\n\n[Image #1]\n\nthen", 1), expected);
    assert_eq!(v2_blocks("look\n\n[Image #1]\n\nthen", 1), expected);
}

#[test]
fn replay_orders_several_images_by_their_markers() {
    let expected = vec![image(2), text("vs"), image(1)];
    assert_eq!(v1_blocks("[Image #2]\n\nvs\n\n[Image #1]", 2), expected);
    assert_eq!(v2_blocks("[Image #2]\n\nvs\n\n[Image #1]", 2), expected);
}

#[test]
fn replay_without_markers_shows_the_text_then_the_images() {
    let expected = vec![text("old prompt"), image(1), image(2)];
    assert_eq!(v1_blocks("old prompt", 2), expected);
    assert_eq!(v2_blocks("old prompt", 2), expected);
}

#[test]
fn replay_keeps_a_marker_without_an_image_as_text() {
    let expected = vec![text("see [Image #7]"), image(1)];
    assert_eq!(v1_blocks("see [Image #7]", 1), expected);
    assert_eq!(v2_blocks("see [Image #7]", 1), expected);
}

#[test]
fn replay_shows_an_image_a_marker_names_twice_only_once() {
    let expected = vec![image(1), text("[Image #1]")];
    assert_eq!(v1_blocks("[Image #1]\n\n[Image #1]", 1), expected);
    assert_eq!(v2_blocks("[Image #1]\n\n[Image #1]", 1), expected);
}

#[test]
fn prompt_from_params_accepts_text_images_and_resources() {
    let params = json!({
        "sessionId": "s1",
        "prompt": [
            {"type": "text", "text": "hello"},
            {"type": "image", "mimeType": "image/png", "data": "abc"},
            {"type": "resource", "resource": {"uri": "file:///tmp/a.rs", "text": "fn main(){}"}},
            {"type": "resource_link", "uri": "file:///tmp/b.rs", "name": "b.rs"}
        ]
    });
    let (text, images) = prompt_from_params(&params).unwrap();
    assert!(text.starts_with("hello\n\n[Image #1]\n\n"), "{text}");
    assert!(text.contains("Embedded resource: file:///tmp/a.rs"));
    assert!(text.contains("Resource link: b.rs"));
    assert_eq!(images, vec![("image/png".to_string(), "abc".to_string())]);
}
