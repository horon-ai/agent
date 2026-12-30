use super::{
    CompactionManager, ContextBudget, ContextBudgetError, ContextBudgetSettings, EMBEDDING_HISTORY_WINDOW,
    MIN_TURNS_TO_KEEP, Message, MethodFailures, SEMANTIC_EMBED_CACHE_CAPACITY, Summary, SummaryLimits,
    TOKEN_HISTORY_WINDOW, compute_context_budget, estimate_compaction_tokens_from_text, recent_cutoff_for_token_budget,
    resolve_budget_reserve_tokens,
};
use horon_agent_compaction_core::{
    align_cutoff_to_turn_start, estimate_compaction_tokens_from_parts, is_user_intent, tail_budget_tokens,
};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

/// Lazily-allocated proactive/semantic compaction history and failure counters.
#[derive(Default)]
pub(super) struct ProactiveSemanticState {
    pub(super) method_failures: MethodFailures,
    pub(super) token_history: VecDeque<u64>,
    pub(super) embedding_history: VecDeque<Vec<f32>>,
    pub(super) semantic_embed_cache: HashMap<u64, (Option<Vec<f32>>, u64)>,
    pub(super) semantic_embed_cache_counter: u64,
}

impl ProactiveSemanticState {
    pub(super) fn push_token(&mut self, tokens: u64) {
        self.token_history.push_back(tokens);
        if self.token_history.len() > TOKEN_HISTORY_WINDOW {
            self.token_history.pop_front();
        }
    }

    pub(super) fn push_embedding(&mut self, embedding: Vec<f32>) {
        self.embedding_history.push_back(embedding);
        if self.embedding_history.len() > EMBEDDING_HISTORY_WINDOW {
            self.embedding_history.pop_front();
        }
    }

    pub(super) fn lookup_embedding(&mut self, key: u64) -> Option<Option<Vec<f32>>> {
        let (cached, recency) = self.semantic_embed_cache.get_mut(&key)?;
        let counter = self.semantic_embed_cache_counter;
        self.semantic_embed_cache_counter = counter.wrapping_add(1);
        *recency = counter;
        Some(cached.clone())
    }

    pub(super) fn insert_embedding(&mut self, key: u64, embedding: Option<Vec<f32>>) {
        if self.semantic_embed_cache.len() >= SEMANTIC_EMBED_CACHE_CAPACITY {
            let oldest_key = self
                .semantic_embed_cache
                .iter()
                .min_by_key(|(_, (_, recency))| *recency)
                .map(|(&key, _)| key);
            if let Some(oldest_key) = oldest_key {
                self.semantic_embed_cache.remove(&oldest_key);
            }
        }
        let counter = self.semantic_embed_cache_counter;
        self.semantic_embed_cache_counter = counter.wrapping_add(1);
        self.semantic_embed_cache.insert(key, (embedding, counter));
    }
}

pub(super) fn shared_compaction_config(config: &crate::config::Config) -> Arc<crate::config::CompactionConfig> {
    static CACHED: Mutex<Option<(usize, Arc<crate::config::CompactionConfig>)>> = Mutex::new(None);
    let ptr = config as *const crate::config::Config as usize;
    let mut cached = CACHED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((cached_ptr, existing)) = cached.as_ref()
        && *cached_ptr == ptr
    {
        return Arc::clone(existing);
    }
    let arc = Arc::new(config.compaction.clone());
    *cached = Some((ptr, Arc::clone(&arc)));
    arc
}

impl CompactionManager {
    pub(super) fn refresh_context_cap(&mut self) {
        let config = crate::config::config();
        let cfg = &self.compaction_config;
        let unchanged = cfg.max_context_tokens == config.compaction.max_context_tokens
            && cfg.reserve_tokens == config.compaction.reserve_tokens
            && cfg.threshold_tokens == config.compaction.threshold_tokens
            && cfg.threshold_percent == config.compaction.threshold_percent
            && cfg.recent_tokens == config.compaction.recent_tokens
            && cfg.summary_max_tokens == config.compaction.summary_max_tokens
            && cfg.method_order == config.compaction.method_order;
        if !unchanged {
            if cfg.mode == config.compaction.mode {
                self.compaction_config = shared_compaction_config(config);
            } else {
                let target = Arc::make_mut(&mut self.compaction_config);
                target.max_context_tokens = config.compaction.max_context_tokens;
                target.reserve_tokens = config.compaction.reserve_tokens;
                target.threshold_tokens = config.compaction.threshold_tokens;
                target.threshold_percent = config.compaction.threshold_percent;
                target.recent_tokens = config.compaction.recent_tokens;
                target.summary_max_tokens = config.compaction.summary_max_tokens;
                target.method_order = config.compaction.method_order.clone();
            }
        }
        self.background_enabled = config.compaction.background;
        self.strategy = self.compaction_config.resolved_strategy(&config.provider);
        self.token_budget = Self::capped_budget(&self.compaction_config, self.model_token_budget);

        let budget = compute_context_budget(
            self.token_budget,
            ContextBudgetSettings {
                reserve_tokens: self.compaction_config.reserve_tokens,
                recent_tokens: self.compaction_config.recent_tokens,
                threshold_tokens: self.compaction_config.threshold_tokens,
                threshold_percent: self.compaction_config.threshold_percent.map(f64::from),
            },
        );
        match budget {
            Ok(budget) => {
                self.context_budget = Some(budget);
                self.context_budget_error = None;
            }
            Err(error) => {
                self.context_budget = None;
                self.context_budget_error = Some(Box::new(error));
            }
        }
    }

    /// Apply `[compaction] max_context_tokens` so a large-window model cannot
    /// push per-turn context past the operator's chosen ceiling.
    pub(super) fn capped_budget(cfg: &crate::config::CompactionConfig, budget: usize) -> usize {
        if cfg.max_context_tokens > 0 {
            budget.min(cfg.max_context_tokens)
        } else {
            budget
        }
    }

    /// Get current token budget
    pub fn token_budget(&self) -> usize {
        self.token_budget
    }

    /// The resolved context budget for the current window.
    pub fn context_budget(&self) -> Option<ContextBudget> {
        self.context_budget
    }

    /// Why the current window cannot hold a compaction budget, if it cannot.
    pub fn context_budget_error(&self) -> Option<ContextBudgetError> {
        self.context_budget_error.as_deref().copied()
    }

    /// Token count at which compaction triggers. 0 when the window cannot hold
    /// a budget (see [`Self::context_budget_error`]).
    pub fn compaction_threshold_tokens(&self) -> usize {
        self.context_budget.map(|budget| budget.threshold_tokens).unwrap_or(0)
    }

    /// Record what the system prompt and the tool schemas of a request cost, so
    /// the estimate stops assuming a full tool catalog the session does not send.
    pub fn set_prompt_overhead_tokens(&mut self, tokens: usize) {
        self.prompt_overhead_tokens = Some(tokens);
    }

    /// Local size of a request with `summary` and `messages`: the measured
    /// overhead replaces the fixed allowance once a request was prepared.
    pub(super) fn context_estimate(&self, summary: Option<&Summary>, messages: &[Message]) -> usize {
        let estimate = estimate_compaction_tokens_from_text(summary, messages, self.token_budget);
        let assumed = estimate_compaction_tokens_from_parts(0, 0, self.token_budget);
        match self.prompt_overhead_tokens {
            // A budget too small for the allowance never counts the overhead.
            Some(measured) if assumed > 0 => estimate - assumed + measured,
            _ => estimate,
        }
    }

    /// Token allowance for the verbatim recent tail.
    pub fn recent_token_allowance(&self, active: &[Message]) -> usize {
        let base = self
            .context_budget
            .map(|budget| budget.recent_tokens)
            .unwrap_or(self.compaction_config.recent_tokens);
        self.scaled_to_report(active, base)
    }

    /// `base` tokens of `active` as the provider counts them.
    ///
    /// A provider report larger than the local estimate means the local count
    /// understates the request; an allowance is divided by that ratio so the
    /// kept context still lands inside the recovery band.
    fn scaled_to_report(&self, active: &[Message], base: usize) -> usize {
        let Some(observed) = self.observed_input_tokens else {
            return base;
        };
        let estimate = self.context_estimate(self.active_summary.as_deref(), active);
        if estimate == 0 {
            return base;
        }
        let ratio = observed as f64 / estimate as f64;
        if ratio.is_finite() && ratio > 1.0 {
            ((base as f64) / ratio).floor().max(1.0) as usize
        } else {
            base
        }
    }

    pub(super) fn summary_limits(&self, window: usize) -> SummaryLimits {
        let reserve = self
            .context_budget
            .map(|budget| budget.reserve)
            .unwrap_or_else(|| resolve_budget_reserve_tokens(self.compaction_config.reserve_tokens, window));
        SummaryLimits::for_window_with_budget(window, reserve, self.compaction_config.summary_max_tokens)
    }

    /// Index of the first message kept verbatim in `all_messages`.
    ///
    /// Retention is measured in tokens, not messages: the newest messages that
    /// fit the recent-tail allowance stay verbatim. At least
    /// [`MIN_TURNS_TO_KEEP`] messages are kept. The newest user message stays
    /// too, unless its turn alone is more than a tail can hold.
    pub fn recent_cutoff(&self, all_messages: &[Message]) -> usize {
        self.recent_cutoff_from(self.active_messages(all_messages))
    }

    pub(super) fn recent_cutoff_from(&self, active: &[Message]) -> usize {
        let allowance = self.recent_token_allowance(active);
        let turn_allowance = self.context_budget.map_or(usize::MAX, |budget| {
            let whole = tail_budget_tokens(
                budget.window,
                budget.threshold_tokens,
                self.compaction_config.reserve_tokens,
            );
            self.scaled_to_report(active, whole)
        });
        let cutoff = recent_cutoff_for_token_budget(active, allowance, MIN_TURNS_TO_KEEP, turn_allowance);
        // Inside the running turn there is no better place to open the tail.
        if active[..cutoff].iter().rposition(is_user_intent) == active.iter().rposition(is_user_intent) {
            return cutoff;
        }
        // Keep the retained tail opening on a user instruction when the slack
        // costs less than half the tail allowance.
        align_cutoff_to_turn_start(active, cutoff, allowance / 2).0
    }
}
