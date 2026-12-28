/// Quality-first default for Claude-capable routes.
pub const DEFAULT_CLAUDE_MODEL: &str = "claude-opus-5-5";

/// Quality-first default for OpenAI-capable routes.
pub const DEFAULT_OPENAI_MODEL: &str = "gpt-6-astra";

/// Available Claude models used by model lists and provider routing.
///
/// NOTE: The Mythos preview family was retired by Anthropic and 404s, so it is
/// intentionally NOT listed here. `claude-fable-5` was briefly retired but is
/// live again. Opus 5.5 launched 2026-09-22. The list is curated best-first;
/// position 0 is the flagship used for post-login default selection.
pub const ALL_CLAUDE_MODELS: &[&str] = &[
    "claude-opus-5-5",
    DEFAULT_CLAUDE_MODEL,
    "claude-opus-5",
    "claude-fable-5-1",
    "claude-fable-5",
    "claude-opus-4-8",
    "claude-opus-4-6",
    "claude-opus-4-6[1m]",
    "claude-sonnet-5",
    "claude-sonnet-4-6",
    "claude-sonnet-4-6[1m]",
    "claude-haiku-4-5",
    "claude-opus-4-5",
    "claude-sonnet-4-5",
    "claude-sonnet-4-20250514",
];

/// Available OpenAI models used by model lists and provider routing.
/// The list is curated best-first; position 0 is the quality-first default.
pub const CHATGPT_WEB_MODEL: &str = "gpt-5.6-pro[web]";

/// GPT Pro reasoning models. These are exposed only on the OpenAI platform
/// API (`api.openai.com` with an `OPENAI_API_KEY`); a subscription OAuth
/// backend rejects them. Keep them in their own list so the OAuth-scoped catalog
/// can never hide them from the picker and so route building can mark them
/// API-key-only.
pub const OPENAI_API_ONLY_PRO_MODELS: &[&str] =
    &["gpt-5.6-pro", "gpt-5.5-pro", "gpt-5.4-pro", "gpt-5.2-pro", "gpt-5-pro"];

/// True when `model` is a GPT Pro model that only works with an OpenAI
/// platform API key (never subscription OAuth).
pub fn is_openai_api_only_pro_model(model: &str) -> bool {
    let trimmed = model.trim();
    OPENAI_API_ONLY_PRO_MODELS
        .iter()
        .any(|pro| trimmed.eq_ignore_ascii_case(pro))
        || (trimmed.len() > 4
            && OPENAI_API_ONLY_PRO_MODELS
                .iter()
                .any(|pro| trimmed.to_ascii_lowercase().starts_with(&format!("{pro}-"))))
}

pub const ALL_OPENAI_MODELS: &[&str] = &[
    // GPT-6 Astra: newest OpenAI flagship (live on api.openai.com and
    // OpenRouter as of 2026-09). Listed explicitly because the frontier
    // auto-promoter only accepts bare numeric ids and would skip the suffix.
    DEFAULT_OPENAI_MODEL,
    "gpt-5.6-sol",
    "gpt-5.6-pro",
    // Web-only route. The `[web]` suffix is intentionally part of the
    // horon-agent model id so it can never be mistaken for an API/Codex model with
    // the same upstream slug.
    CHATGPT_WEB_MODEL,
    "gpt-5.6",
    "gpt-5.6-terra",
    "gpt-5.6-luna",
    "gpt-5.5-pro",
    "gpt-5.5",
    "gpt-5.4",
    "gpt-5.4-pro",
    "gpt-5.3-codex",
    "gpt-5.3-codex-spark",
    "gpt-5.2-chat-latest",
    "gpt-5.2-codex",
    "gpt-5.2-pro",
    "gpt-5.1-codex-mini",
    "gpt-5.1-codex-max",
    "gpt-5.2",
    "gpt-5.1-chat-latest",
    "gpt-5.1",
    "gpt-5.1-codex",
    "gpt-5-chat-latest",
    "gpt-5-codex",
    "gpt-5-codex-mini",
    "gpt-5-pro",
    "gpt-5-mini",
    "gpt-5-nano",
    "gpt-5",
];

/// Default context window size when model-specific data isn't known.
pub const DEFAULT_CONTEXT_LIMIT: usize = 200_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCapabilities {
    pub provider: Option<String>,
    pub context_window: Option<usize>,
}

fn normalize_provider_id(provider: &str) -> String {
    provider.trim().to_ascii_lowercase()
}

pub fn provider_key_from_hint(provider_hint: Option<&str>) -> Option<&'static str> {
    let normalized = normalize_provider_id(provider_hint?);
    match normalized.as_str() {
        "anthropic" | "claude" => Some("claude"),
        "openai" => Some("openai"),
        "openrouter" => Some("openrouter"),
        "copilot" | "github copilot" => Some("copilot"),
        "antigravity" => Some("antigravity"),
        "gemini" | "google gemini" => Some("gemini"),
        "cursor" => Some("cursor"),
        _ => None,
    }
}

pub fn is_listable_model_name(model: &str) -> bool {
    let trimmed = model.trim();
    !trimmed.is_empty() && !matches!(trimmed, "copilot models" | "openrouter models")
}

fn model_id_for_capability_lookup(model: &str, provider: Option<&str>) -> (String, bool) {
    let normalized = model.trim().to_ascii_lowercase();
    let (base, is_1m) = crate::model_id::split_long_context(&normalized);

    let lookup = if matches!(provider, Some("openrouter")) || base.contains('/') {
        crate::model_id::slash_base(base).to_string()
    } else {
        base.to_string()
    };

    (lookup, is_1m)
}

fn copilot_context_limit_for_model(model: &str) -> usize {
    match model {
        "claude-sonnet-4" | "claude-sonnet-4-6" | "claude-sonnet-4.6" => 128_000,
        "claude-opus-4-6" | "claude-opus-4.6" | "claude-opus-4.6-fast" => 200_000,
        "claude-opus-4.5" | "claude-opus-4-5" => 200_000,
        "claude-sonnet-4.5" | "claude-sonnet-4-5" => 200_000,
        "claude-haiku-4.5" | "claude-haiku-4-5" => 200_000,
        "gpt-4o" | "gpt-4o-mini" => 128_000,
        m if m.starts_with("gpt-4o") => 128_000,
        m if m.starts_with("gpt-4.1") => 128_000,
        m if m.starts_with("gpt-5") => 128_000,
        "o3-mini" | "o4-mini" => 128_000,
        m if m.starts_with("gemini-2.0-flash") => 1_000_000,
        m if m.starts_with("gemini-2.5") => 1_000_000,
        m if m.starts_with("gemini-3") => 1_000_000,
        m if m.starts_with("gemini-4") || m.starts_with("gemini-helium") => 1_000_000,
        _ => 128_000,
    }
}

/// Return the static provider class for a built-in model name.
///
/// Root providers may layer runtime-only provider catalogs on top of this.
pub fn provider_for_model_with_hint(model: &str, provider_hint: Option<&str>) -> Option<&'static str> {
    if let Some(provider) = provider_key_from_hint(provider_hint) {
        return Some(provider);
    }

    let model = model.trim();
    if model.contains('@') {
        Some("openrouter")
    } else if ALL_CLAUDE_MODELS.contains(&model) {
        Some("claude")
    } else if ALL_OPENAI_MODELS.contains(&model) {
        Some("openai")
    } else if model.contains('/') {
        Some("openrouter")
    } else if model.starts_with("claude-") {
        Some("claude")
    } else if model.starts_with("gpt-") {
        Some("openai")
    } else if model.starts_with("gemini-") {
        Some("gemini")
    } else {
        None
    }
}

pub fn provider_for_model(model: &str) -> Option<&'static str> {
    provider_for_model_with_hint(model, None)
}

/// Whether `model` is a Claude id whose long-context behavior
/// [`crate::anthropic::anthropic_context_mode`] can classify.
///
/// This deliberately accepts *any* versioned `claude-*` id rather than a
/// hardcoded prefix list: the classifier itself is version-aware and defaults
/// optimistically for new generations, so newly released Claude models no
/// longer silently fall through to the 200K default (issues #450, #577, #578).
/// Unversioned/unknown-shaped ids still fall through to the dynamic cache.
fn base_is_known_claude_model(base: &str) -> bool {
    let normalized = base.to_ascii_lowercase();
    if !normalized.starts_with("claude") {
        return false;
    }
    crate::anthropic::claude_id_has_parseable_version(&normalized)
}

pub fn context_limit_for_model_with_provider_and_cache(
    model: &str,
    provider_hint: Option<&str>,
    cached_context_limit: impl Fn(&str) -> Option<usize>,
) -> Option<usize> {
    let raw_model_had_vendor_prefix = model.contains('/');
    // A custom OpenAI-compatible endpoint can serve ids that carry another
    // vendor's name: `anthropic/claude-sonnet-4` behind an endpoint configured
    // as `deepseek` is still a Claude-named id, but the window that matters is
    // the endpoint's. The static Claude table is only authoritative when the
    // endpoint is Anthropic itself or a routing gateway that labels its ids
    // `vendor/model`. Anywhere else the configured or catalogued value must be
    // honoured, which the comment on `cached_context_limit` already promises.
    let endpoint_is_anthropic_or_gateway = match provider_hint {
        Some(hint) => matches!(
            normalize_provider_id(hint).as_str(),
            "anthropic"
                | "claude"
                | "openai"
                | "openrouter"
                | "copilot"
                | "github copilot"
                | "antigravity"
                | "gemini"
                | "google gemini"
                | "cursor"
        ),
        None => true,
    };
    let foreign_ids_on_custom_endpoint = raw_model_had_vendor_prefix && !endpoint_is_anthropic_or_gateway;
    let provider = provider_key_from_hint(provider_hint).or_else(|| provider_for_model(model));
    let (model, is_1m) = model_id_for_capability_lookup(model, provider);
    let model = model.as_str();

    if matches!(provider, Some("copilot")) {
        return Some(copilot_context_limit_for_model(model));
    }

    // Claude models: classify long-context behavior centrally. For generations
    // verified against the live API this is authoritative, because the live
    // catalog's `max_input_tokens` over-advertises 1M for models that are
    // actually 200K-capped (e.g. `claude-sonnet-4-5`). For newer generations the
    // classification is an optimistic guess, so catalog/config data below wins
    // and the guess is only a last-resort fallback (issues #450, #577, #578).
    let claude_static_limit = base_is_known_claude_model(model).then(|| {
        let mode = crate::anthropic::anthropic_context_mode(model);
        if is_1m {
            mode.long_context_window()
        } else {
            mode.default_context_window()
        }
    });
    if !foreign_ids_on_custom_endpoint
        && claude_static_limit.is_some()
        && crate::anthropic::anthropic_context_mode_is_verified(model)
    {
        return claude_static_limit;
    }

    // Honor an explicitly configured/cached context limit before applying broad
    // model-family fallbacks (e.g. custom openai-compatible providers may serve
    // GPT-named models with different context windows). See issue #541.
    if let Some(limit) = cached_context_limit(model) {
        return Some(limit);
    }

    // Spark variant has a smaller context window than the full codex model.
    if model.starts_with("gpt-5.3-codex-spark") {
        return Some(128_000);
    }

    if model.starts_with("gpt-5.2-chat") || model.starts_with("gpt-5.1-chat") || model.starts_with("gpt-5-chat") {
        return Some(128_000);
    }

    // GPT-5.4-family and GPT-6-family models should default to the long-context
    // window. The live Codex OAuth catalog can still override this via the
    // dynamic cache above.
    if model.starts_with("gpt-5.4") || model.starts_with("gpt-6") {
        return Some(1_000_000);
    }

    // Most GPT-5.x codex/reasoning models: 272k per Codex backend API.
    if model.starts_with("gpt-5") {
        return Some(272_000);
    }

    if [
        "gemini-2.0-flash",
        "gemini-2.5",
        "gemini-3",
        "gemini-4",
        "gemini-helium",
    ]
    .iter()
    .any(|prefix| model.starts_with(prefix))
    {
        return Some(1_000_000);
    }

    // Open-weight model families served by many OpenAI-compatible gateways
    // (Z.AI, Moonshot, MiniMax, Alibaba, etc.). Their `/v1/models` endpoints
    // frequently omit `context_length`, so without this classifier these models
    // fall back to the generic 200K default even when their real window is
    // larger (e.g. GLM-5.2's 1M). This is checked AFTER the dynamic cache so a
    // live catalog or user `context_window` config always wins.
    if let Some(limit) = open_weight_family_context_limit(model) {
        return Some(limit);
    }

    // Last resort for unverified Claude generations: the optimistic static
    // classification, which is far better than falling back to the 200K default.
    claude_static_limit
}

/// Best-effort context window for well-known open-weight model families.
///
/// Keyed on the canonical (lowercased, slash-stripped) model id so the same
/// family resolves consistently regardless of which gateway serves it and how
/// it spells version numbers (`glm-4.7`, `glm-47`, `glm-4p7`). Values reflect
/// each family's published context window; a live `/v1/models` catalog or an
/// explicit user `context_window` config overrides these upstream.
pub fn open_weight_family_context_limit(model: &str) -> Option<usize> {
    let m = model;

    // --- Z.AI GLM family ---
    if m.contains("glm") {
        // GLM-5.2 and GLM-5.3 support a 1M-token context window.
        if m.contains("glm-5.2")
            || m.contains("glm-5.3")
            || m.contains("glm-52")
            || m.contains("glm-53")
            || m.contains("glm-5p2")
            || m.contains("glm-5p3")
        {
            return Some(1_000_000);
        }
        // GLM-5 / GLM-5.1 and GLM-4.6 / GLM-4.7: 200K context.
        if m.contains("glm-5")
            || m.contains("glm-4.7")
            || m.contains("glm-47")
            || m.contains("glm-4p7")
            || m.contains("glm-4-7")
            || m.contains("glm-4.6")
            || m.contains("glm-46")
            || m.contains("glm-4p6")
        {
            return Some(200_000);
        }
        // GLM-4.5 and earlier GLM-4: 128K context.
        if m.contains("glm-4") {
            return Some(128_000);
        }
    }

    // --- DeepSeek (check V4 before V3 so the more specific match wins) ---
    // DeepSeek renamed `deepseek-v4-flash` to `deepseek-flash` (the versioned id
    // still works as a hidden alias upstream but is no longer listed by
    // /v1/models). `deepseek-v4-pro` kept its name. Match the renamed Flash id
    // too, otherwise it silently dropped to the generic 200K default.
    if m.contains("deepseek-v4") || m.contains("deepseek-flash") {
        return Some(1_000_000);
    }
    if m.contains("deepseek-v3.2") || m.contains("deepseek-v3p2") || m.contains("deepseek-v3-2") {
        return Some(163_840);
    }
    if m.contains("deepseek-v3") {
        return Some(131_072);
    }

    // --- Moonshot Kimi family ---
    // Kimi Code serves the flagship under the bare id `k3` (no `kimi` in the
    // id), so match the bare `k<n>` shape too (issue #577).
    if m.contains("kimi") || is_bare_kimi_id(m) {
        // An explicit `-256k` variant overrides the family default.
        if m.ends_with("-256k") {
            return Some(262_144);
        }
        // K3 and newer ship a 1M window; K2 and earlier are 256K.
        if kimi_generation(m).is_some_and(|generation| generation >= 3) {
            return Some(1_048_576);
        }
        return Some(262_144);
    }

    // --- MiniMax M2 family: 204,800 context ---
    if m.contains("minimax") {
        return Some(204_800);
    }

    // --- Celeris celeris-1: 131,072 total (prompt + completion) window ---
    if m.contains("celeris") {
        return Some(131_072);
    }

    // --- Xiaomi MiMo V2.6 (Pro, Flash, Ultraspeed): 1 Mi tokens (issue #1401) ---
    if m.contains("mimo-v2.6") || m.contains("mimo-v2-6") {
        return Some(1_048_576);
    }

    // --- Xiaomi MiMo V2 family: 256K context ---
    if m.contains("mimo") {
        return Some(262_144);
    }

    // --- Meta Muse Spark family: 1 Mi tokens ---
    if m.contains("muse-spark") {
        return Some(1_048_576);
    }

    // --- Alibaba GTE-Qwen2 retrieval models: 32K context ---
    if m.contains("gte-qwen") {
        return Some(32_768);
    }
    // --- Alibaba Qwen3 / Qwen3.5 family: 256K context ---
    if m.contains("qwen3") || m.contains("qwen-3") {
        return Some(262_144);
    }

    // --- OpenAI gpt-oss open weights: 131K context ---
    if m.contains("gpt-oss") {
        return Some(131_072);
    }

    // --- Meta Llama 3.x: 128K context ---
    if m.contains("llama-3") {
        return Some(131_072);
    }

    // --- Nous Hermes 4 (Llama-based): 128K context ---
    if m.contains("hermes-4") {
        return Some(131_072);
    }

    // --- Google Gemma 3: 128K context ---
    if m.contains("gemma-3") {
        return Some(131_072);
    }

    // --- Mistral small 3.x: 128K context ---
    if m.contains("mistral-small-3") {
        return Some(131_072);
    }

    // --- xAI grok-code-fast: 256K context ---
    if m.contains("grok-code-fast") {
        return Some(256_000);
    }

    // --- Perplexity Sonar: 128K context ---
    if m.contains("sonar") {
        return Some(128_000);
    }

    None
}

/// Whether `model` is a bare Moonshot Kimi id like `k2`, `k3`, or `k3-turbo`,
/// as served by `api.kimi.com/coding` without the `kimi` prefix.
fn is_bare_kimi_id(model: &str) -> bool {
    let Some(rest) = model.strip_prefix('k') else {
        return false;
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return false;
    }
    // Only a version suffix may follow the digits (`k3`, `k3-turbo`, `k2.5`).
    matches!(rest[digits.len()..].chars().next(), None | Some('-') | Some('.'))
}

/// Parse the Kimi generation number from ids like `kimi-k2`, `k3`, `kimi-k3-turbo`.
fn kimi_generation(model: &str) -> Option<u32> {
    let bytes = model.as_bytes();
    for (index, window) in bytes.windows(2).enumerate() {
        if window[0] != b'k' || !window[1].is_ascii_digit() {
            continue;
        }
        // Require a word boundary before the `k` so `mk4` style ids don't match.
        if index > 0 && (bytes[index - 1].is_ascii_alphanumeric()) {
            continue;
        }
        let digits: String = model[index + 1..].chars().take_while(|c| c.is_ascii_digit()).collect();
        return digits.parse().ok();
    }
    None
}

pub fn context_limit_for_model_with_provider(model: &str, provider_hint: Option<&str>) -> Option<usize> {
    context_limit_for_model_with_provider_and_cache(model, provider_hint, |_| None)
}

pub fn context_limit_for_model(model: &str) -> Option<usize> {
    context_limit_for_model_with_provider(model, None)
}

/// Normalize a Copilot-style model name to the canonical form used by our
/// provider model lists. Copilot uses dots in version numbers (e.g.
/// `claude-opus-4.6`) while canonical lists use hyphens (`claude-opus-4-6`).
/// Returns None if no normalization is needed (model already canonical or unknown).
pub fn normalize_copilot_model_name(model: &str) -> Option<&'static str> {
    for canonical in ALL_CLAUDE_MODELS.iter().chain(ALL_OPENAI_MODELS.iter()) {
        if *canonical == model {
            return None;
        }
    }
    let normalized = model.replace('.', "-");
    ALL_CLAUDE_MODELS
        .iter()
        .chain(ALL_OPENAI_MODELS.iter())
        .find(|canonical| **canonical == normalized)
        .copied()
}
