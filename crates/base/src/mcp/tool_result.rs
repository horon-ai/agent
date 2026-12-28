//! What one `tools/call` result becomes in the conversation.
//!
//! Every route to a server tool (its own proxy, `mcp_call`, and a package's
//! server) converts through [`tool_output`], so they cannot show the model
//! different things for the same reply.

use super::protocol::{ContentBlock, ResourceContent, ResourceLink, ToolCallResult};
use super::tool::{base64_decoded_len, render_resource_content};
use base64::Engine as _;
use horon_agent_tool_types::{ToolImage, ToolOutput, ToolVerdict};

/// The size up to which `read` shows an image to the model.
const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;

/// Convert a server's reply: text stays text, an image is attached so the model
/// sees it, and a block the model cannot take is named instead of dropped.
pub fn tool_output(result: ToolCallResult, title: String, accept_large_output: bool) -> ToolOutput {
    let has_text = result
        .content
        .iter()
        .any(|block| matches!(block, ContentBlock::Text { text } if !text.trim().is_empty()));
    let mut parts = Vec::with_capacity(result.content.len());
    let mut images = Vec::new();
    for block in result.content {
        match block {
            ContentBlock::Text { text } => parts.push(text),
            ContentBlock::Image { data, mime_type } => parts.push(attach_image(&mime_type, &data, &title, &mut images)),
            ContentBlock::Audio { data, mime_type } => parts.push(audio_line(&mime_type, &data)),
            ContentBlock::Resource { resource } => parts.push(embedded_resource(resource, &title, &mut images)),
            ContentBlock::ResourceLink(link) => parts.push(resource_link_line(&link)),
            ContentBlock::Unsupported => parts.push(UNSUPPORTED_BLOCK.to_string()),
        }
    }
    // A server is asked to repeat structured content as text. One that does not
    // would otherwise look like a tool that returned nothing.
    if !has_text && let Some(structured) = &result.structured_content {
        parts.push(structured.to_string());
    }

    let text = crate::message::strip_ansi_escape_sequences(&parts.join("\n"));
    let text = if accept_large_output {
        text
    } else {
        super::budget::fit_to_budget(&text, super::budget::MCP_RESULT_TOKEN_BUDGET)
    };
    let mut output = if result.is_error {
        ToolOutput::new(format!("Error: {text}")).with_verdict(ToolVerdict::Failed)
    } else {
        ToolOutput::new(text)
    };
    output.images = images;
    output.with_title(title)
}

pub(super) const UNSUPPORTED_BLOCK: &str = "[Content of a type this version cannot show]";

pub(super) fn audio_line(mime_type: &str, data: &str) -> String {
    format!("[Audio: {mime_type} (~{} bytes)]", base64_decoded_len(data))
}

/// A link the model can follow with `mcp` `read_resource`.
pub(super) fn resource_link_line(link: &ResourceLink) -> String {
    let mut line = format!("[Resource link: {}", link.uri);
    if let Some(name) = link.title.as_deref().or(link.name.as_deref()) {
        line.push_str(&format!(" ({name})"));
    }
    if let Some(mime_type) = &link.mime_type {
        line.push_str(&format!(" {mime_type}"));
    }
    if let Some(description) = &link.description {
        line.push_str(&format!(": {description}"));
    }
    line.push(']');
    line
}

fn embedded_resource(resource: ResourceContent, title: &str, images: &mut Vec<ToolImage>) -> String {
    match (&resource.text, &resource.blob, &resource.mime_type) {
        (None, Some(blob), Some(mime_type)) if mime_type.starts_with("image/") => {
            format!(
                "[Resource: {}] {}",
                resource.uri,
                attach_image(mime_type, blob, title, images)
            )
        }
        _ => render_resource_content(resource),
    }
}

/// Attach one base64 image and return the line that stands for it in the text.
///
/// Only a format every provider accepts is attached: a stored block a provider
/// rejects would fail every later request of the session.
fn attach_image(mime_type: &str, data: &str, title: &str, images: &mut Vec<ToolImage>) -> String {
    let size = base64_decoded_len(data);
    let refused = |reason: &str| format!("[Image: {mime_type} (~{size} bytes), not shown: {reason}]");
    if size > MAX_IMAGE_BYTES {
        return refused("larger than 20 MB");
    }
    let bytes = match base64::engine::general_purpose::STANDARD.decode(data.trim()) {
        Ok(bytes) => bytes,
        Err(_) => return refused("its data is not valid base64"),
    };
    match crate::image_normalize::normalize_image_bytes(bytes) {
        Ok(image) => {
            let line = format!("[Image: {} ({} bytes)]", image.media_type, image.data.len());
            images.push(ToolImage {
                media_type: image.media_type.to_string(),
                data: base64::engine::general_purpose::STANDARD.encode(&image.data),
                label: Some(title.to_string()),
            });
            line
        }
        Err(reason) => refused(&reason),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    fn output(result: serde_json::Value) -> ToolOutput {
        let result = serde_json::from_value(result).expect("a valid tools/call result");
        tool_output(result, "mcp:qa:tool".to_string(), false)
    }

    #[test]
    fn every_block_of_a_result_reaches_the_model() {
        let shown = output(serde_json::json!({ "content": [
            { "type": "text", "text": "before" },
            { "type": "image", "mimeType": "image/png", "data": PNG },
            { "type": "audio", "mimeType": "audio/wav", "data": "AAAA" },
            { "type": "resource_link", "uri": "qa://one", "name": "one", "mimeType": "text/plain" },
            { "type": "resource", "resource": { "uri": "qa://x", "text": "embedded" } },
            { "type": "from_the_future", "payload": 1 },
            { "type": "text", "text": "after" },
        ]}));
        assert_eq!(
            shown.output,
            "before\n[Image: image/png (70 bytes)]\n[Audio: audio/wav (~3 bytes)]\n\
             [Resource link: qa://one (one) text/plain]\nembedded\n\
             [Content of a type this version cannot show]\nafter"
        );
        assert_eq!(shown.images.len(), 1);
        assert_eq!(shown.images[0].media_type, "image/png");
    }

    #[test]
    fn structured_content_is_shown_when_the_server_sent_no_text() {
        let only_structured = output(serde_json::json!({ "structuredContent": { "sum": 3.5 } }));
        assert_eq!(only_structured.output, r#"{"sum":3.5}"#);
        let both = output(serde_json::json!({
            "content": [{ "type": "text", "text": "3.5" }],
            "structuredContent": { "sum": 3.5 },
        }));
        assert_eq!(both.output, "3.5");
    }

    #[test]
    fn an_image_no_provider_accepts_is_named_and_not_attached() {
        let shown = output(serde_json::json!({ "isError": true, "content": [
            { "type": "image", "mimeType": "image/png", "data": "bm90IGFuIGltYWdl" },
        ]}));
        assert!(shown.images.is_empty());
        assert!(
            shown
                .output
                .starts_with("Error: [Image: image/png (~12 bytes), not shown: "),
            "{}",
            shown.output
        );
        assert_eq!(shown.verdict, Some(ToolVerdict::Failed));
    }
}
