use horon_agent_provider_core::pricing as core_pricing;
use horon_agent_provider_core::{RouteCheapnessEstimate, RouteCostConfidence, RouteCostSource};
/// Monotonic generation bumped on every auth invalidation. Route-catalog memos
/// snapshot this at build time so `AuthStatus::invalidate_cache()` immediately
/// invalidates every provider's memoized catalog, not just the pricing inputs.
static AUTH_PRICING_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn auth_pricing_generation() -> u64 {
    AUTH_PRICING_GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

/// Bump the generation so every catalog memo rebuilt its pricing inputs.
/// Called from `AuthStatus::invalidate_cache()` so route labels update
/// immediately after credentials change.
pub(crate) fn invalidate_auth_pricing_memos() {
    AUTH_PRICING_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn openai_oauth_pricing(model: &str) -> RouteCheapnessEstimate {
    core_pricing::openai_oauth_pricing(model)
}

fn usd_to_micros(usd: f64) -> u64 {
    (usd * 1_000_000.0).round() as u64
}

/// Unified metered per-token pricing resolver for any provider/model pair.
///
/// `source_key` is the cross-provider activity key (see
/// [`crate::provider_activity::source_key_for_provider_label`]), e.g.
/// `openai:api-key`, `openai-compatible:deepseek`.
///
/// Resolution order:
///   1. Curated static tables (exact, hand-reviewed) for OpenAI.
///   2. The live models.dev pricing catalog cache (140+ providers).
///
/// Returns `None` when nothing can price the route, so callers can
/// distinguish "unknown" from "free" instead of silently guessing.
pub fn metered_pricing_for_source(source_key: &str, model: &str) -> Option<RouteCheapnessEstimate> {
    metered_pricing_for_source_with_tier(source_key, model, None)
}

/// Like [`metered_pricing_for_source`] but honoring the active service tier
/// (`/fast on` priority tier, OpenAI flex) which changes per-token rates on
/// the premium models.
pub fn metered_pricing_for_source_with_tier(
    source_key: &str,
    model: &str,
    service_tier: Option<&str>,
) -> Option<RouteCheapnessEstimate> {
    // 1. Curated static tables.
    let static_estimate = match source_key {
        "openai:api-key" => core_pricing::openai_api_pricing_with_tier(model, service_tier),
        _ => None,
    };
    if static_estimate.is_some() {
        return static_estimate;
    }

    // 2. Live models.dev catalog (disk cache; refreshes in the background).
    let (cost, matched) = match crate::model_pricing::lookup_with_provenance(source_key, model) {
        Some(hit) => hit,
        None => {
            // For custom OpenAI-compatible profiles whose models.dev table did not
            // match (or before a catalog refresh exists), fall back to curated vendor
            // pricing for well-known upstream OpenAI/Anthropic model ids so spend caps
            // still track usage instead of treating them as $0.0000.
            if source_key.starts_with("openai-compatible:")
                && crate::model_pricing::models_dev_provider_id(source_key).is_none()
            {
                return core_pricing::openai_api_pricing_with_tier(model, service_tier)
                    .or_else(|| core_pricing::anthropic_api_pricing_with_tier(model, service_tier));
            }
            return None;
        }
    };
    // A price borrowed from other providers' listings (reseller fallback) is
    // a reasonable estimate, not the route's own published rate.
    let (confidence, note) = match matched {
        crate::model_pricing::PricingMatch::ProviderTable => (RouteCostConfidence::High, "models.dev pricing catalog"),
        crate::model_pricing::PricingMatch::CrossProvider => (
            RouteCostConfidence::Medium,
            "models.dev pricing catalog (inferred from other providers)",
        ),
    };
    Some(RouteCheapnessEstimate::metered(
        RouteCostSource::ModelsDevCatalog,
        confidence,
        usd_to_micros(cost.input_usd_per_mtok),
        usd_to_micros(cost.output_usd_per_mtok),
        cost.cache_read_usd_per_mtok.map(usd_to_micros),
        Some(note.to_string()),
    ))
}

/// Estimated USD for one request's reported token usage on a per-token route.
///
/// `source_key` uses the activity-ledger convention (`openai:api-key`,
/// `openai-compatible:<id>`). Returns `None` when the route cannot be priced,
/// so callers can show "unknown" instead of a misleading `$0`.
///
/// OpenAI counts cache reads and writes inside `input`. Other providers are
/// inferred: cache writes or reads larger than input imply split accounting.
pub fn metered_usage_cost_usd(
    source_key: &str,
    model: &str,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_creation: u64,
) -> Option<f64> {
    let estimate = metered_pricing_for_source(source_key, model)?;
    let per_tok = |micros: u64| micros as f64 / 1_000_000.0 / 1_000_000.0;
    let input_price = per_tok(estimate.input_price_per_mtok_micros?);
    let output_price = per_tok(estimate.output_price_per_mtok_micros?);
    let read_price = estimate
        .cache_read_price_per_mtok_micros
        .map(per_tok)
        .unwrap_or(input_price);
    let openai = source_key.starts_with("openai:");
    let split = !openai && (cache_creation > 0 || cache_read > input);
    let fresh = if split {
        input
    } else {
        input.saturating_sub(cache_read).saturating_sub(cache_creation)
    };
    let write_multiplier = if openai { 1.25 } else { 1.0 };
    let cost = fresh as f64 * input_price
        + output as f64 * output_price
        + cache_read as f64 * read_price
        + cache_creation as f64 * input_price * write_multiplier;
    cost.is_finite().then_some(cost)
}

pub(crate) fn cheapness_for_route(model: &str, _provider: &str, api_method: &str) -> Option<RouteCheapnessEstimate> {
    use horon_agent_provider_core::{AuthRoute, DualAuthProvider};

    // Every OpenAI route bills through the platform API key, so the metered
    // price table applies to both legacy method spellings.
    if AuthRoute::parse(api_method).is_some_and(|route| route.provider == DualAuthProvider::OpenAI) {
        return Some(
            metered_pricing_for_source("openai:api-key", model).unwrap_or_else(|| openai_oauth_pricing(model)),
        );
    }

    if let Some(profile_id) = api_method.strip_prefix("openai-compatible:") {
        return metered_pricing_for_source(&format!("openai-compatible:{}", profile_id), model);
    }

    None
}
