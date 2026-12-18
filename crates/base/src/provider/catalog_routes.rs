use super::{
    ModelRoute, MultiProvider, ProviderRegistry, cached_live_models_for_openai_compatible_profile, dedupe_model_routes,
    is_listable_model_name,
};
use std::collections::HashSet;

/// Build the full route catalog.
///
/// Every configured OpenAI-compatible profile contributes its models here; the
/// active direct profile contributes its own live catalog through the compatible
/// profile path, so it is skipped in this scan.
pub(super) fn multiprovider_model_routes(provider: &MultiProvider) -> Vec<ModelRoute> {
    let routes_started = std::time::Instant::now();
    provider.spawn_openai_catalog_refresh_if_needed();

    let mut routes = Vec::new();
    let mut added_direct_openai_compatible_routes = append_openai_compatible_profile_routes(provider, &mut routes);
    // The runtime serving the session lists its own models too: the configured
    // ones and those its last explicit refresh read from the endpoint's
    // `/models`. The configuration alone would hide every model the endpoint
    // offers that the profile does not name.
    if let Some(execution) = provider.execution_provider() {
        let live = execution.model_routes();
        added_direct_openai_compatible_routes |= !live.is_empty();
        routes.extend(live);
    }

    let total_ms = routes_started.elapsed().as_millis();
    if total_ms >= 250 || std::env::var("HORON_AGENT_LOG_MODEL_PICKER_TIMING").is_ok() {
        crate::logging::info(&format!(
            "[TIMING] model_routes: routes={}, total={}ms",
            routes.len(),
            total_ms,
        ));
    }

    let routes_before_filter = routes.len();

    // Drop obviously non-chat models (embeddings, speech, rerankers, etc.) that
    // some compatible profiles (NVIDIA NIM / FPT / Chutes) dump wholesale into
    // their catalogs. Without this the picker is flooded with hundreds of
    // unusable entries.
    routes.retain(|route| is_listable_model_name(&route.model));

    let routes = dedupe_model_routes(routes);

    // Structured, always-on summary of catalog route building: it records how
    // many routes each provider contributed, so a shared log explains why a
    // model was or was not offered. No secrets here.
    log_model_routes_summary(
        "build",
        &routes,
        routes_before_filter,
        added_direct_openai_compatible_routes,
        total_ms,
    );

    routes
}

/// Configured OpenAI-compatible profiles (NVIDIA NIM, Groq, ...), excluding
/// the active direct profile, which contributes its own live catalog.
/// Returns whether any routes were added.
fn append_openai_compatible_profile_routes(provider: &MultiProvider, routes: &mut Vec<ModelRoute>) -> bool {
    let active_profile_id = ProviderRegistry::new(provider).active_compatible_profile_id();
    let mut added_any = false;
    for profile in crate::provider_catalog::openai_compatible_profiles().iter().copied() {
        // The active compatible provider contributes its own
        // live memory/disk catalog below. Do not preempt it with the generic
        // configured-profile path, because its in-memory catalog may be newer
        // than the disk snapshot that this non-active profile path can read.
        if active_profile_id.as_deref() == Some(profile.id) {
            continue;
        }
        if !crate::provider_catalog::openai_compatible_profile_is_configured(profile) {
            continue;
        }

        let profile_routes = direct_openai_compatible_profile_routes(profile);
        added_any |= !profile_routes.is_empty();
        routes.extend(profile_routes);
    }

    // User-defined named provider profiles (`[providers.<name>]` in
    // config.toml). Their statically declared `[[providers.<name>.models]]`
    // entries (and `default_model`) must surface in the picker with a route
    // back to that profile, even when the profile is not the active provider
    // (issue #444).
    for (profile_name, profile_config) in &crate::config::config().providers {
        // The active runtime already contributes this profile's models (with
        // live-catalog freshness) via the active compatible-profile path.
        if active_profile_id.as_deref() == Some(profile_name.as_str()) {
            continue;
        }
        let named_routes = named_provider_profile_routes(profile_name, profile_config);
        added_any |= !named_routes.is_empty();
        routes.extend(named_routes);
    }
    added_any
}

/// Picker routes for one built-in OpenAI-compatible profile.
fn direct_openai_compatible_profile_routes(
    profile: crate::provider_catalog::OpenAiCompatibleProfile,
) -> Vec<ModelRoute> {
    let resolved = crate::provider_catalog::resolve_openai_compatible_profile_endpoint(profile, None);
    // Pure read: the catalog scheduler owns refresh cadence, so rendering
    // routes cannot fan out HTTP requests.
    let (models, from_live_catalog) =
        if let Some((models, _cache_is_stale)) = cached_live_models_for_openai_compatible_profile(&resolved) {
            (models, true)
        } else {
            let mut models = crate::provider_catalog::openai_compatible_profile_static_models(profile);
            if models.is_empty()
                && let Some(default_model) = resolved
                    .default_model
                    .as_deref()
                    .map(str::trim)
                    .filter(|model| !model.is_empty())
            {
                models.push(default_model.to_string());
            }
            (models, false)
        };
    if models.is_empty() {
        return Vec::new();
    }

    let api_method = format!("openai-compatible:{}", resolved.id);
    let detail = if from_live_catalog {
        resolved.api_base.clone()
    } else if resolved.api_base.trim().is_empty() {
        "fallback: static provider model list".to_string()
    } else {
        format!("{}; fallback: static provider model list", resolved.api_base)
    };

    let mut seen = HashSet::with_capacity(models.len());
    let keep: Vec<bool> = models
        .iter()
        .map(|model| {
            is_listable_model_name(model)
                && crate::provider_catalog::openai_compatible_profile_model_supports_chat(&resolved.id, model)
                && seen.insert(model.as_str())
        })
        .collect();
    let mut routes = Vec::with_capacity(seen.len());
    drop(seen);
    for (model, keep) in models.into_iter().zip(keep) {
        if keep {
            routes.push(ModelRoute {
                model,
                provider: resolved.display_name.clone(),
                api_method: api_method.clone(),
                available: true,
                detail: detail.clone(),
                usage: None,
                cheapness: None,
            });
        }
    }
    routes
}

/// Picker routes for one user-defined named provider profile from config.
///
/// Text-capable static models plus the profile's `default_model` are offered;
/// models declared image-only via `input = ["image"]` are excluded.
fn named_provider_profile_routes(
    profile_name: &str,
    profile_config: &crate::config::NamedProviderConfig,
) -> Vec<ModelRoute> {
    let mut models: Vec<&str> = profile_config
        .models
        .iter()
        .filter(|model| {
            // `input` empty means unspecified (assume text-capable).
            model.input.is_empty() || model.input.iter().any(|input| input == "text")
        })
        .map(|model| model.id.trim())
        .filter(|id| !id.is_empty())
        .collect();
    if models.is_empty()
        && let Some(default_model) = profile_config
            .default_model
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty())
    {
        models.push(default_model);
    }
    if models.is_empty() {
        return Vec::new();
    }

    let api_method = format!("openai-compatible:{}", profile_name);
    let detail = if profile_config.base_url.trim().is_empty() {
        "configured provider profile".to_string()
    } else {
        profile_config.base_url.trim().to_string()
    };

    let mut seen = HashSet::with_capacity(models.len());
    let mut routes = Vec::with_capacity(models.len());
    for model in models {
        if !is_listable_model_name(model) || !seen.insert(model) {
            continue;
        }
        routes.push(ModelRoute {
            model: model.to_string(),
            provider: profile_name.to_string(),
            api_method: api_method.clone(),
            available: true,
            detail: detail.clone(),
            usage: None,
            cheapness: None,
        });
    }
    routes
}

/// Count routes per provider label (lowercased, spaces removed) so the catalog
/// summary log shows where the picker entries came from.
fn provider_route_counts(routes: &[ModelRoute]) -> std::collections::BTreeMap<String, usize> {
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for route in routes {
        let key = route.provider.trim().to_ascii_lowercase().replace(' ', "_");
        let key = if key.is_empty() { "unknown".to_string() } else { key };
        *counts.entry(key).or_insert(0) += 1;
    }
    counts
}

/// Emit a structured, non-secret summary of model-route building. Callers pass
/// the credential-detection flags they already computed so the log explains why
/// each provider's routes were or were not produced.
fn log_model_routes_summary(
    phase: &str,
    routes: &[ModelRoute],
    routes_before_filter: usize,
    direct_openai_compatible: bool,
    total_ms: u128,
) {
    let available = routes.iter().filter(|route| route.available).count();
    let per_provider = provider_route_counts(routes)
        .into_iter()
        .map(|(provider, count)| format!("{provider}:{count}"))
        .collect::<Vec<_>>()
        .join(",");

    crate::logging::event_info(
        "model_routes_summary",
        vec![
            ("phase", phase.to_string()),
            ("routes_total", routes.len().to_string()),
            ("routes_available", available.to_string()),
            ("routes_before_filter", routes_before_filter.to_string()),
            (
                "routes_dropped",
                routes_before_filter.saturating_sub(routes.len()).to_string(),
            ),
            ("direct_openai_compatible", direct_openai_compatible.to_string()),
            ("by_provider", per_provider),
            ("build_ms", total_ms.to_string()),
        ],
    );
}

#[path = "catalog_remote_routes.rs"]
mod remote;
pub use remote::*;
