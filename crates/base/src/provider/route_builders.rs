use super::pricing::cheapness_for_route;
use super::{ModelRoute, provider_for_model};
use std::collections::BTreeSet;

pub fn is_listable_model_name(model: &str) -> bool {
    let trimmed = model.trim();
    !trimmed.is_empty()
        && !matches!(trimmed, "copilot models" | "openrouter models")
        && !model_name_is_likely_non_chat(trimmed)
}

/// Heuristic to keep obviously non-chat models (embeddings, speech, image,
/// rerankers, etc.) out of the chat model picker. OpenAI-compatible profiles
/// (e.g. NVIDIA NIM, FPT, Chutes, Groq) and Bedrock expose their *entire*
/// catalog, which otherwise floods the picker with hundreds of models that
/// can't be used for chat. The match is conservative and token-boundary aware
/// so it won't drop a legitimately named chat model.
pub fn model_name_is_likely_non_chat(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    // Strip any provider/path prefix so "01-ai/yi-large" -> matches on the full
    // string but boundary tokens still work across '/', '.', '-', '_' and ':'.
    let tokens: Vec<&str> = lower
        .split(|c: char| !(c.is_ascii_alphanumeric()))
        .filter(|t| !t.is_empty())
        .collect();

    // Substring markers that are unambiguous regardless of token boundaries.
    const SUBSTRING_MARKERS: &[&str] = &[
        "embed",
        "embedding",
        "rerank",
        "reranker",
        "whisper",
        "speech",
        "tts",
        "stt",
        "transcribe",
        "voxtral",
        "moderation",
        "guard",
        "upscale",
        "outpaint",
        "nemoretriever",
        "riva-translate",
        "gpt-audio",
        "style-transfer",
        "video-detector",
        "dall-e",
    ];
    if SUBSTRING_MARKERS.iter().any(|m| lower.contains(m)) {
        return true;
    }

    // Whole-token markers (avoid false positives like "vits" inside a word).
    const TOKEN_MARKERS: &[&str] = &[
        "vits",
        "pegasus",
        "asr",
        "ocr",
        "kie",
        "vad",
        "diffusion",
        "image",
        "vision",
        "bge",
        "gte",
        "e5",
        "nvclip",
        "orpheus",
        "lyria",
        "deplot",
        "parse",
        "gliner",
        "fuyu",
        "kosmos",
        "neva",
        "vila",
        "nvembed",
        "reward",
        "sora",
        "dalle",
        "realtime",
        "audio",
        "video",
    ];
    // Vision-language chat is legitimate, but a vision/chat marker must not
    // rescue an independently disqualifying media token (such as Sora).
    let vision_chat = tokens.contains(&"instruct") || tokens.contains(&"chat") || tokens.contains(&"vl");
    tokens
        .iter()
        .any(|t| TOKEN_MARKERS.contains(t) && !(*t == "vision" && vision_chat))
}

pub fn openrouter_catalog_model_id(model: &str) -> Option<String> {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return None;
    }

    match provider_for_model(trimmed) {
        Some("openai") => Some(format!("openai/{}", trimmed)),
        Some("openrouter") => Some(trimmed.to_string()),
        _ => None,
    }
}

pub fn listable_model_names_from_routes(routes: &[ModelRoute]) -> Vec<String> {
    let mut models = Vec::new();
    let mut seen = BTreeSet::new();
    for route in routes {
        if is_listable_model_name(&route.model) && seen.insert(route.model.clone()) {
            models.push(route.model.clone());
        }
    }
    models
}

pub fn build_openai_api_key_route(model: &str, available: bool, detail: impl Into<String>) -> ModelRoute {
    build_openai_route(model, "openai-api-key", available, detail)
}

fn build_openai_route(model: &str, api_method: &str, available: bool, detail: impl Into<String>) -> ModelRoute {
    ModelRoute {
        model: model.to_string(),
        provider: "OpenAI".to_string(),
        api_method: api_method.to_string(),
        available,
        detail: detail.into(),
        usage: None,
        cheapness: cheapness_for_route(model, "OpenAI", api_method),
    }
}
