//! Background scheduler for OpenAI-compatible provider catalog refreshes.
//!
//! Historically, catalog refreshes were scheduled as a *side effect of
//! rendering routes*: every `model_routes()` build walked every configured
//! OpenAI-compatible profile and, for each stale or missing disk cache,
//! scheduled a background `/models` fetch. Because the route memo has a short
//! TTL, that meant attaching a new session (or opening the model picker) could
//! fan out dozens of HTTP requests.
//!
//! Rendering and refreshing are now separate concerns:
//!
//! - Route building is pure: it reads disk/memory caches and never performs or
//!   schedules I/O.
//! - This scheduler owns refresh cadence. One process-global task sweeps the
//!   configured profiles on a fixed interval and asks the runtime hook to
//!   refresh only the caches that are actually stale or missing.
//!
//! The registered runtime-side refresh hook applies its own per-profile
//! single-flight guard and exponential failure backoff, so a sweep is cheap and
//! idempotent.

use std::sync::OnceLock;
use std::time::Duration;

/// How often the sweeper wakes up. Individual profiles refresh far less often:
/// the sweep only acts on caches that are already stale (15 minutes) or
/// missing, and the runtime enforces per-profile backoff on top of that.
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// Delay before the first sweep. Startup already has plenty of contention
/// (auth, session restore, first render), and cached catalogs are served
/// immediately, so there is no reason to add a request burst to it.
const INITIAL_SWEEP_DELAY: Duration = Duration::from_secs(10);

static SCHEDULER_STARTED: OnceLock<()> = OnceLock::new();

/// Invalidate every memoized route catalog in the process. Called when
/// catalogs change out-of-band (refresh completion, auth changes), which is
/// what keeps the route memo TTL a backstop rather than the mechanism.
pub fn bump_catalog_generation() {
    super::bump_catalog_generation();
}

/// Start the background catalog sweeper once per process.
///
/// Safe and cheap to call from hot paths (route building calls it): after the
/// first successful start this is a single atomic load. It is a no-op when no
/// tokio runtime is available, and will start on a later call once one is.
pub(crate) fn ensure_started() {
    // The models.dev pricing catalog is refreshed on the same cadence: read
    // the on-disk catalog and schedule one background fetch when it is missing
    // or stale. `schedule_refresh` keeps this off unless `[features]
    // pricing_refresh` or `HORON_AGENT_PRICING_REFRESH=1` enables it, so the
    // default one-shot never leaves the machine. `ensure_fresh` checks that
    // gate before it reads the catalog, so a disabled refresh costs no disk
    // read here; lookups keep their own lazy read.
    crate::model_pricing::ensure_fresh();
    if SCHEDULER_STARTED.get().is_some() {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        // No runtime yet (early startup, sync tests, CLI one-shots). Leave the
        // OnceLock unset so a later call from an async context can start it.
        return;
    };
    if SCHEDULER_STARTED.set(()).is_err() {
        return;
    }

    handle.spawn(async move {
        let initial_delay = if any_configured_profile_needs_refresh() {
            INITIAL_SWEEP_DELAY
        } else {
            SWEEP_INTERVAL
        };
        tokio::time::sleep(initial_delay).await;
        loop {
            sweep_stale_profile_catalogs();
            tokio::time::sleep(SWEEP_INTERVAL).await;
        }
    });
}

/// Whether at least one configured built-in OpenAI-compatible profile currently
/// has a missing or stale catalog cache that warrants the short initial sweep.
fn any_configured_profile_needs_refresh() -> bool {
    crate::provider_catalog::openai_compatible_profiles()
        .iter()
        .copied()
        .any(|profile| {
            crate::provider_catalog::openai_compatible_profile_is_configured(profile)
                && profile_catalog_cache_needs_refresh(profile)
        })
}

/// Whether a profile's on-disk catalog cache is missing, mismatched, or stale
/// and therefore worth a background refresh.
///
/// This is the pure predicate the sweeper acts on. Route building deliberately
/// does not call it: rendering must never schedule I/O.
pub(crate) fn profile_catalog_cache_needs_refresh(profile: crate::provider_catalog::OpenAiCompatibleProfile) -> bool {
    let resolved = crate::provider_catalog::resolve_openai_compatible_profile(profile);
    match super::cached_live_models_for_openai_compatible_profile(&resolved) {
        Some((_, cache_is_stale)) => cache_is_stale,
        // Missing or endpoint-mismatched cache: nothing usable to serve.
        None => true,
    }
}

/// Schedule refreshes for every configured profile whose catalog cache is
/// stale or missing. Returns the number of refreshes actually scheduled, which
/// is typically zero on most sweeps.
fn sweep_stale_profile_catalogs() -> usize {
    let mut scheduled = 0usize;

    for profile in crate::provider_catalog::openai_compatible_profiles().iter().copied() {
        if !crate::provider_catalog::openai_compatible_profile_is_configured(profile) {
            continue;
        }
        if !profile_catalog_cache_needs_refresh(profile) {
            continue;
        }
        if super::external::maybe_schedule_profile_catalog_refresh(profile, "scheduled catalog sweep") {
            scheduled += 1;
        }
    }

    if scheduled > 0 {
        crate::logging::info(&format!(
            "Catalog sweep scheduled {} background provider catalog refresh(es)",
            scheduled
        ));
    }

    scheduled
}
