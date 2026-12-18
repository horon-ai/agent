//! Context-window resolution matrix.
//!
//! Companion to `provider_matrix.rs`. Where that suite sweeps *auth and
//! endpoint* state, this one sweeps the state space of **how a context window
//! gets resolved**, because that resolution is where a specific, recurring
//! class of bug lives.
//!
//! Why this deserves its own suite: an over-reported window is a silent
//! correctness bug, not a crash. horon-agent budgets prompts and triggers compaction
//! from `Provider::context_window()`. If that number is larger than what the
//! endpoint actually serves, the request is built too big, the server truncates
//! it, and the user sees a model that has "forgotten" the conversation while
//! the context gauge still looks healthy. Nothing fails loudly. The repo has
//! already paid for this several times:
//!
//! - #403: a session-routing `<profile>:<model>` prefix defeated the per-model
//!   lookup, so a 128K endpoint was budgeted at the provider default.
//! - #447: llama.cpp reports its serving window only under `meta.n_ctx`, so
//!   local models fell back to the generic 200K default.
//! - #541: a user-configured window for a GPT-named model lost to a
//!   model-family fallback.
//! - #577/#578: Claude ids fell through to 200K, and the live catalog
//!   over-advertised 1M for models that are actually 200K-capped.
//! - Ollama: `/v1/models` omits `context_length` entirely while the server caps
//!   at `OLLAMA_CONTEXT_LENGTH` (default 4096) and truncates silently.
//!
//! Every one of those is the same shape: one resolution source disagreed with
//! another, and the wrong one won. Per-provider unit tests each covered their
//! own case after the fact. This suite instead states the cross-cutting
//! invariants once, so the *next* provider added inherits the guardrail.
//!
//! Everything here is offline and hermetic: no network, no live catalog.

use horon_agent_provider_core::context_limit_for_model_with_provider_and_cache;

/// A window big enough to matter but not plausibly a real model limit, used to
/// prove a configured/cached value actually wins rather than coincidentally
/// matching a fallback.
const SENTINEL_WINDOW: usize = 123_456;

/// Invariant: an explicitly configured or cached window beats every generic
/// fallback (regression shape of #541).
///
/// This is the single most important rule in the file. Configured/cached data
/// is endpoint-specific ground truth; family heuristics are guesses. When a
/// guess outranks ground truth, horon-agent over-budgets a real endpoint. Note the
/// model ids below deliberately look like well-known models, because that name
/// collision is exactly what caused #541.
#[test]
fn configured_window_wins_over_family_fallbacks() {
    let deceptive_ids = [
        "gpt-4o",
        "gpt-5.3-codex-spark",
        "deepseek-v4-flash",
        "qwen3.6-35b-a2000-128k",
        "llama3.2",
    ];

    for model in deceptive_ids {
        let resolved = context_limit_for_model_with_provider_and_cache(model, None, |candidate| {
            (candidate == model).then_some(SENTINEL_WINDOW)
        });
        assert_eq!(
            resolved,
            Some(SENTINEL_WINDOW),
            "configured window for {model} lost to a generic fallback, which is how #541 \
             over-budgeted a custom endpoint serving a GPT-named model"
        );
    }
}
