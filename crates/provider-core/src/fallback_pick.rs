//! Pick the "next best" model route to fall back to after a provider error.
//!
//! When the active model/route fails (auth error, rate limit, provider outage,
//! a broken API key while an OAuth login still works, ...), the UI offers the
//! user a one-keypress switch to a usable alternative and resends the turn. This
//! module is the single, pure source of truth for *which* alternative to offer.
//!
//! It is intentionally provider-agnostic and side-effect free so it can be unit
//! tested exhaustively and reused by both the local and remote TUI paths.

use crate::{ModelRoute, ModelRouteApiMethod, model_route_provider_labels_match};

/// Whether an api_method authenticates via an OAuth / subscription login rather
/// than a metered API key. Subscription logins are preferred as fallbacks: they
/// are the most likely path to "just work" when an API key is broken/unfunded,
/// and they bill against a flat subscription instead of per-token cost.
fn api_method_is_oauth(api_method: &ModelRouteApiMethod) -> bool {
    matches!(
        api_method,
        ModelRouteApiMethod::ClaudeOAuth
            | ModelRouteApiMethod::OpenAIOAuth
            | ModelRouteApiMethod::CodeAssistOAuth
            | ModelRouteApiMethod::GrokBuild
    )
}

fn models_match(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

fn api_methods_match(a: &str, b: &str) -> bool {
    ModelRouteApiMethod::parse(a) == ModelRouteApiMethod::parse(b)
}

/// Extra context about the failure that triggered the fallback search.
#[derive(Debug, Clone, Copy, Default)]
pub struct FallbackPickOptions {
    /// The failure was a credential/auth failure (expired OAuth session,
    /// invalid API key, failed token refresh, ...). Every route that uses the
    /// same credential is equally broken, so:
    /// - when the failed api_method is known, all same-provider routes with
    ///   that method are excluded (not just the same model), and
    /// - when the failed api_method is unknown, all same-provider routes are
    ///   excluded because any of them could share the broken credential.
    pub credential_failure: bool,
}

/// Whether `error` looks like a credential/auth failure for the active route's
/// provider account (expired or revoked OAuth session, failed token refresh,
/// invalid API key). Used to widen the fallback exclusion set: a broken
/// credential breaks every model behind it, so offering a sibling model on the
/// same credential would fail identically.
pub fn error_looks_like_credential_failure(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    let markers = [
        "token refresh failed",
        "refresh_token_invalidated",
        "refresh token was previously rejected",
        "re-authenticate",
        "session has ended",
        "authentication_error",
        "invalid_grant",
        "invalid x-api-key",
        "invalid api key",
        "incorrect api key",
        "api key not valid",
        "token expired",
        "unauthorized",
        "oauth token expired",
        "no refresh token",
        "credentials have been revoked",
        "please log in again",
        "run /login",
    ];
    markers.iter().any(|marker| lower.contains(marker))
}

/// Pick the index of the best alternative route to fall back to, given the
/// currently-selected route that just failed.
///
/// Ranking (lower tier wins; ties broken to keep the result stable and to
/// prefer subscription logins, then original catalog order):
///
/// 1. **Same model, different auth method** - e.g. the active `claude-api`
///    route's key is broken but a `claude-oauth` login for the *same* model is
///    available. This is the least disruptive switch (identical model, just a
///    different credential) and is exactly the case cross-provider failover
///    cannot currently handle.
/// 2. **Same provider, different model** - stay on the provider the user chose
///    when only a sibling model is usable.
/// 3. **Different provider** - last resort cross-provider hop.
///
/// Returns `None` when no *available* route other than the current one exists.
pub fn pick_next_fallback_route(
    routes: &[ModelRoute],
    current_model: &str,
    current_provider: &str,
    current_api_method: &str,
) -> Option<usize> {
    pick_next_fallback_route_with_options(
        routes,
        current_model,
        current_provider,
        current_api_method,
        FallbackPickOptions::default(),
    )
}

/// [`pick_next_fallback_route`] with failure-classification options.
pub fn pick_next_fallback_route_with_options(
    routes: &[ModelRoute],
    current_model: &str,
    current_provider: &str,
    current_api_method: &str,
    options: FallbackPickOptions,
) -> Option<usize> {
    let unknown_method = current_api_method.trim().is_empty();
    routes
        .iter()
        .enumerate()
        .filter(|(_, route)| route.available)
        .filter_map(|(index, route)| {
            let same_model = models_match(&route.model, current_model);
            let same_method = api_methods_match(&route.api_method, current_api_method);
            let same_provider = model_route_provider_labels_match(&route.provider, current_provider)
                || models_match(&route.provider, current_provider);

            // Never offer the exact route that just failed. When the caller does
            // not know which auth method the failed route used (empty
            // `current_api_method`, e.g. a remote session without route
            // bookkeeping), any same-model route on the same provider could be
            // that exact failed route, so skip those too instead of offering
            // the user a "fallback" that is guaranteed to fail identically.
            if same_model && same_provider && (same_method || unknown_method) {
                return None;
            }

            // A credential failure breaks every route that authenticates with
            // the same credential, not just the failed model. Skip them all so
            // the offer is a route that can plausibly work.
            if options.credential_failure && same_provider && (same_method || unknown_method) {
                return None;
            }

            let tier = if same_model && !same_method {
                0
            } else if same_provider {
                1
            } else {
                2
            };

            // Within a tier, prefer subscription (OAuth) logins, then preserve
            // the catalog's original ordering for determinism.
            let prefers_oauth = u8::from(!api_method_is_oauth(&ModelRouteApiMethod::parse(&route.api_method)));

            Some((tier, prefers_oauth, index))
        })
        .min()
        .map(|(_, _, index)| index)
}
