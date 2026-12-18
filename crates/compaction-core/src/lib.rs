use horon_agent_message_types::{ContentBlock, Message, Role};
pub use horon_agent_token_estimate::{TokenFamily, estimate_tokens, estimate_tokens_for_family};
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

pub mod handoff_frame;
mod payload_error;
pub mod pruning;
use payload_error::contains_independent_status_code;
pub use payload_error::is_request_payload_too_large_error;

/// Default token budget (200k tokens - matches Claude's actual context limit)
pub const DEFAULT_TOKEN_BUDGET: usize = 200_000;

/// If context is above this threshold when compaction starts, do a synchronous
/// hard-compact (drop old messages) so the API call doesn't fail.
pub const CRITICAL_THRESHOLD: f32 = 0.95;

/// Minimum threshold for manual compaction (can compact at any time above this)
pub const MANUAL_COMPACT_MIN_THRESHOLD: f32 = 0.10;

/// Absolute minimum turns to keep during emergency compaction
pub const MIN_TURNS_TO_KEEP: usize = 2;

/// Max bytes (UTF-8 length, not chars) for a single tool result during emergency truncation
pub const EMERGENCY_TOOL_RESULT_MAX_CHARS: usize = 4000;

/// Max chars to keep for an inline image payload during emergency recovery.
/// Images are usually base64 screenshots; at hard-threshold time the useful
/// state should be represented by nearby tool text/summary, not by replaying a
/// huge raw image in the recent tail.
pub const EMERGENCY_IMAGE_MAX_CHARS: usize = 1024;

/// Approximate maximum request body size (in base64 characters) we aim to keep
/// the transcript under when recovering from a provider "request too large" /
/// 413 payload error. Anthropic rejects requests whose serialized body exceeds
/// roughly 32 MB; this distinct failure mode is driven almost entirely by inline
/// base64 images, which the normal token-budget accounting deliberately
/// undercounts (see `IMAGE_TOKEN_COST`). We target a conservative budget well
/// under the hard provider cap so a single retry reliably fits.
pub const PAYLOAD_IMAGE_CHAR_BUDGET: usize = 12 * 1024 * 1024;

/// Labels the token-estimation scheme the compaction pipeline measures with.
///
/// Documentation only: no decision branches on it. A report that quotes a token
/// count can quote this string, and a change to the rates in
/// `horon-agent-token-estimate` must bump it.
pub const TOKEN_ESTIMATE_VERSION: &str = "script-aware-v2";

/// Characters per token assumed when a token budget has to be turned back into
/// a character allowance.
///
/// The inverse direction only. Characters are never turned into tokens with a
/// fixed factor: [`estimate_text_tokens`] prices each script separately, and
/// dividing by four is exactly the error this split removes. The value stays 4
/// so a token budget still buys the character allowance it bought before.
pub const CHARS_PER_TOKEN_UPPER_BOUND: usize = 4;

/// Approximate token cost charged for a single inline image.
///
/// Image content blocks carry base64-encoded payloads that are often hundreds
/// of kilobytes. Counting that raw base64 length as message text (len / 4)
/// massively overestimates the real context cost: providers tokenize images by
/// resolution, not by transport-encoded byte length, and a typical screenshot
/// costs on the order of ~1-2k tokens regardless of base64 size. Using the raw
/// length caused the token estimate to balloon far above the real
/// provider-observed input, spuriously tripping the compaction threshold and
/// driving repeated back-to-back ("triple") compactions that could not bring
/// the estimate down because the images stayed in the recent kept turns.
///
/// We charge a flat, slightly conservative per-image token budget instead.
pub const IMAGE_TOKEN_COST: usize = 1_600;

/// Fixed token overhead for system prompt + tool definitions.
/// These are not counted in message content but do count toward the context limit.
/// Estimated conservatively: ~8k tokens for system prompt + ~10k for 50+ tools.
pub const SYSTEM_OVERHEAD_TOKENS: usize = 18_000;

// ── Context budget policy (D6) ──────────────────────────────────────────────
//
// One owner decides when compaction runs and how much of the window stays
// verbatim. The budget is derived from the model window in three steps: a
// reserve (headroom for the response and provider-side overhead), a trigger
// point, and a recent-tail token allowance. The trigger is always clamped by
// the reserve so compaction can never target a point that leaves no room to
// answer.

/// Default headroom kept free below the trigger point.
pub const DEFAULT_RESERVE_TOKENS: usize = 16_384;

/// Fraction of the window that scales the reserve. A larger configured reserve
/// is never lowered below it.
pub const RESERVE_WINDOW_FRACTION: f64 = 0.15;

/// Default token allowance for the verbatim recent tail.
pub const DEFAULT_RECENT_TOKENS: usize = 20_000;

/// Ceiling on the default trigger. Every request re-reads the whole transcript,
/// so a 1M-class window compacts here instead of waiting for 85% of the window.
pub const DEFAULT_THRESHOLD_CEILING_TOKENS: usize = 690_000;

/// Fraction of the trigger point the kept tail may reach after compaction.
pub const COMPACTION_RECOVERY_BAND: f64 = 0.8;

/// Hard ceiling on a generated summary, shared by the default output budget.
pub const MAX_SUMMARY_TOKENS: usize = DEFAULT_RESERVE_TOKENS;

/// Budget settings resolved from `[compaction]`. `None` marks a value the user
/// never chose, which the small-window reserve exception has to distinguish
/// from an explicit value that happens to equal the default.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextBudgetSettings {
    pub reserve_tokens: Option<usize>,
    pub recent_tokens: usize,
    pub threshold_tokens: Option<usize>,
    pub threshold_percent: Option<f64>,
}

impl Default for ContextBudgetSettings {
    fn default() -> Self {
        Self {
            reserve_tokens: None,
            recent_tokens: DEFAULT_RECENT_TOKENS,
            threshold_tokens: None,
            threshold_percent: None,
        }
    }
}

/// Effective reserve: the configured value, raised to at least 15% of the
/// window. A larger configured reserve is never lowered.
pub fn effective_reserve_tokens(configured: Option<usize>, window: usize) -> usize {
    let proportional = (window as f64 * RESERVE_WINDOW_FRACTION) as usize;
    configured.unwrap_or(DEFAULT_RESERVE_TOKENS).max(proportional)
}

/// Reserve used to decide how much prompt the window can hold.
///
/// The default absolute reserve predates small windows and can leave no
/// practical budget. A defaulted reserve that cannot fit recovers to the 15%
/// proportional reserve; an explicit reserve, even one equal to the default,
/// still wins.
pub fn resolve_budget_reserve_tokens(configured: Option<usize>, window: usize) -> usize {
    let reserve = effective_reserve_tokens(configured, window);
    let proportional = ((window as f64 * RESERVE_WINDOW_FRACTION) as usize).max(1);
    let defaulted_impossible = configured.is_none() && reserve >= window.saturating_sub(proportional);
    if defaulted_impossible || reserve >= window {
        proportional
    } else {
        reserve
    }
}

/// Reserve kept below the trigger when the recovery band sizes the tail.
///
/// This is the explicit reserve when the user chose one, and the smaller of
/// the resolved reserve and the default otherwise.
pub fn reserve_floor_tokens(configured: Option<usize>, window: usize) -> usize {
    let resolved = resolve_budget_reserve_tokens(configured, window);
    configured.map_or(resolved.min(DEFAULT_RESERVE_TOKENS), |tokens| tokens.min(resolved))
}

/// Prompt budget below `window`: the window less its reserve, capped at
/// `window - 1` so it never reaches the whole window.
pub fn prompt_budget_tokens(window: usize, reserve: usize) -> usize {
    window.saturating_sub(reserve).min(window.saturating_sub(1))
}

/// Trigger point for one window. A fixed token count wins over a percentage,
/// and both win over the default prompt budget; the default is capped at
/// [`DEFAULT_THRESHOLD_CEILING_TOKENS`].
pub fn resolve_threshold_tokens(window: usize, reserve: usize, settings: ContextBudgetSettings) -> usize {
    if let Some(fixed) = settings.threshold_tokens.filter(|tokens| *tokens > 0) {
        if fixed >= window {
            return prompt_budget_tokens(window, reserve);
        }
        return fixed.min(window.saturating_sub(1)).max(1);
    }
    if let Some(percent) = settings
        .threshold_percent
        .filter(|percent| percent.is_finite() && *percent > 0.0)
    {
        let percent = percent.clamp(1.0, 99.0);
        return ((window as f64) * (percent / 100.0)) as usize;
    }
    prompt_budget_tokens(window, reserve).min(DEFAULT_THRESHOLD_CEILING_TOKENS)
}

/// Token allowance for the verbatim recent tail after compaction.
///
/// The band is 80% of the trigger; the tail gets what the band leaves above
/// the reserve floor, or half the band when the floor alone fills it.
pub fn recent_tokens_for_window(
    window: usize,
    threshold_tokens: usize,
    configured_reserve: Option<usize>,
    configured_recent: usize,
) -> usize {
    let band = (threshold_tokens as f64 * COMPACTION_RECOVERY_BAND) as usize;
    let reserve_floor = reserve_floor_tokens(configured_reserve, window);
    let tail_budget = if band > reserve_floor {
        band - reserve_floor
    } else {
        band / 2
    };
    configured_recent.min(tail_budget.max(1))
}

/// Output budget for one summary: `min(0.8 * reserve, 16,384)` by default.
pub fn summary_output_budget_tokens(reserve: usize, configured: Option<usize>) -> usize {
    configured
        .filter(|tokens| *tokens > 0)
        .unwrap_or_else(|| ((reserve as f64 * 0.8) as usize).min(MAX_SUMMARY_TOKENS))
}

/// Input budget for one summary: 80% of the window less the output it must
/// leave room for.
pub fn summary_input_budget_tokens(window: usize, max_output_tokens: usize) -> usize {
    ((window as f64 * 0.8) as usize)
        .saturating_sub(max_output_tokens)
        .max(1)
}

/// Resolved budget for one context window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextBudget {
    pub window: usize,
    pub reserve: usize,
    pub threshold_tokens: usize,
    pub recent_tokens: usize,
}

/// A zero window cannot hold any budget; compaction cannot be planned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextBudgetError {
    ZeroContextWindow,
}

impl std::fmt::Display for ContextBudgetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("context window is zero; no compaction budget can be derived")
    }
}

impl std::error::Error for ContextBudgetError {}

/// Derive the context budget for `window`.
pub fn compute_context_budget(
    window: usize,
    settings: ContextBudgetSettings,
) -> Result<ContextBudget, ContextBudgetError> {
    if window == 0 {
        return Err(ContextBudgetError::ZeroContextWindow);
    }
    let reserve = resolve_budget_reserve_tokens(settings.reserve_tokens, window);
    let threshold_tokens = resolve_threshold_tokens(window, reserve, settings);
    let recent_tokens = recent_tokens_for_window(
        window,
        threshold_tokens,
        settings.reserve_tokens,
        settings.recent_tokens,
    );
    Ok(ContextBudget {
        window,
        reserve,
        threshold_tokens,
        recent_tokens,
    })
}

/// Context size to measure: the conservative (larger) of the local estimate and
/// the provider-reported usage. Cache-hit tokens are part of the context and are
/// never subtracted; `effective_context_tokens_from_usage` already returns the
/// full prompt size for both accounting styles.
pub fn conservative_context_tokens(estimate_tokens: usize, observed_input_tokens: Option<u64>) -> usize {
    let observed = observed_input_tokens
        .and_then(|tokens| usize::try_from(tokens).ok())
        .unwrap_or(0);
    estimate_tokens.max(observed)
}

/// Provider-reported context plus the tokens appended after that report.
///
/// The report covers the prompt that was sent, so the messages added since are
/// unaccounted for. `estimate_at_report` is the local measurement of that same
/// request; the difference to `current_estimate` is the tail. Without an anchor,
/// only the report is trustworthy.
pub fn observed_context_tokens(
    observed_input_tokens: u64,
    estimate_at_report: Option<u64>,
    current_estimate: usize,
) -> usize {
    let observed = usize::try_from(observed_input_tokens).unwrap_or(usize::MAX);
    let tail = estimate_at_report.map_or(0, |anchor| {
        current_estimate.saturating_sub(usize::try_from(anchor).unwrap_or(usize::MAX))
    });
    observed.saturating_add(tail)
}

/// Index of the first message kept verbatim when the recent tail is limited to
/// `recent_tokens` tokens.
///
/// Messages are measured in tokens ([`message_token_count`]), so a Korean
/// message is no longer priced by its UTF-8 byte length. At least
/// `min_turns` messages are always kept, and the newest user message is always
/// inside the kept tail so the current request is never summarized away. Tool
/// call/result pairing is enforced by the caller with [`safe_compaction_cutoff`].
pub fn recent_cutoff_for_token_budget(messages: &[Message], recent_tokens: usize, min_turns: usize) -> usize {
    let mut retained = 0usize;
    let mut cutoff = None;
    let floor = messages.len().saturating_sub(min_turns);
    for (index, message) in messages.iter().enumerate().rev() {
        retained = retained.saturating_add(message_token_count(message));
        if message_has_tool_result(message) {
            continue;
        }
        if retained > recent_tokens && cutoff.is_some_and(|start| start <= floor) {
            break;
        }
        cutoff = Some(index);
    }
    let cutoff = cutoff.unwrap_or(0);
    messages
        .iter()
        .rposition(is_user_intent)
        .map_or(cutoff, |index| cutoff.min(index))
}

pub fn is_user_intent(message: &Message) -> bool {
    if message.role != Role::User || message_has_tool_result(message) {
        return false;
    }
    message.content.iter().any(|block| match block {
        ContentBlock::Text { text, .. } => {
            let text = text.trim_start();
            !text.is_empty()
                && !text.starts_with("<system-reminder>")
                && !text.starts_with("[Attached image associated with the preceding tool result:")
        }
        ContentBlock::Image { .. } | ContentBlock::Audio { .. } => true,
        _ => false,
    })
}

fn message_has_tool_result(message: &Message) -> bool {
    message
        .content
        .iter()
        .any(|block| matches!(block, ContentBlock::ToolResult { .. }))
}

/// Move a recent-tail cutoff back to the start of the turn it lands inside.
///
/// The kept tail should open on a user instruction, not on the middle of a
/// tool round. When the slack between the planned cutoff and the nearest turn
/// start is worth less than `slack_tokens`, pulling the cutoff back keeps the
/// tail coherent for the same price. Otherwise the cutoff stays where it was
/// and the split is reported so the summary prompt can explain the partial
/// turn.
///
/// Returns `(cutoff, split)`. `split` is true only when the returned cutoff is
/// not a turn start, i.e. the kept tail still begins mid-turn.
pub fn align_cutoff_to_turn_start(messages: &[Message], cutoff: usize, slack_tokens: usize) -> (usize, bool) {
    if cutoff == 0 || cutoff >= messages.len() || pruning::is_turn_start(&messages[cutoff]) {
        return (cutoff, false);
    }
    let start = match messages[..cutoff].iter().rposition(pruning::is_turn_start) {
        Some(start) => start,
        None => return (cutoff, true),
    };
    let moved: usize = messages[start..cutoff].iter().map(message_token_count).sum();
    if moved <= slack_tokens {
        (start, false)
    } else {
        (cutoff, true)
    }
}

/// Rolling window size for token history (proactive/semantic modes)
pub const TOKEN_HISTORY_WINDOW: usize = 20;

/// Maximum characters to embed per message (first N chars capture semantic content)
pub const EMBED_MAX_CHARS_PER_MSG: usize = 512;

/// Rolling window of per-turn embeddings used for topic-shift detection
pub const EMBEDDING_HISTORY_WINDOW: usize = 10;

/// Per-manager semantic embedding cache capacity.
pub const SEMANTIC_EMBED_CACHE_CAPACITY: usize = 256;

pub const SUMMARY_PROMPT: &str = r#"Summarize our conversation so you can continue this work later.

Write in natural language with these sections:
- **Context:** What we're working on and why (1-2 sentences)
- **What we did:** Key actions taken, files changed, problems solved
- **Current state:** What works, what's broken, what's next
- **User preferences:** Specific requirements or decisions they made

Be concise but preserve important details. You can search the full conversation later if you need exact error messages or code snippets."#;

/// A completed summary covering turns up to a certain point
#[derive(Debug, Clone)]
pub struct Summary {
    pub text: String,
    pub openai_encrypted_content: Option<String>,
    /// Ordered provider-native window, replayed whole when non-empty.
    ///
    /// `/responses/compact` returns the canonical next context window: a
    /// compaction item plus the items the server retained. Only the ordered
    /// array can be replayed, so it is carried instead of being reduced to one
    /// `encrypted_content` string.
    pub native_window: Vec<serde_json::Value>,
    /// Route that produced `native_window`.
    ///
    /// Mirrors `StoredNativeRoute` in session-types; conversion happens where
    /// the state is persisted or restored. A native window is replayable only
    /// on the route that created it.
    pub native_route: Option<NativeRouteBinding>,
    pub covers_up_to_turn: usize,
    pub original_turn_count: usize,
}

/// Provider/model/route identity a native compaction window is bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeRouteBinding {
    pub provider: String,
    pub model: String,
    pub route: Option<String>,
}

impl NativeRouteBinding {
    /// Whether this binding describes the same route as the given one.
    ///
    /// A missing recorded route matches any current route; a recorded one must
    /// match exactly, so switching from OAuth to an API key on the same model is
    /// still a different route.
    pub fn matches(&self, provider: &str, model: &str, route: Option<&str>) -> bool {
        self.provider.eq_ignore_ascii_case(provider)
            && self.model == model
            && match (self.route.as_deref(), route) {
                (Some(bound), Some(current)) => bound == current,
                (Some(_), None) => false,
                (None, _) => true,
            }
    }
}

/// Event emitted when compaction is applied
#[derive(Debug, Clone)]
pub struct CompactionEvent {
    pub trigger: String,
    pub pre_tokens: Option<u64>,
    pub post_tokens: Option<u64>,
    pub tokens_saved: Option<u64>,
    pub duration_ms: Option<u64>,
    pub messages_dropped: Option<usize>,
    pub messages_compacted: Option<usize>,
    pub summary_chars: Option<usize>,
    pub active_messages: Option<usize>,
}

/// What happened when ensure_context_fits was called
#[derive(Debug, Clone, PartialEq)]
pub enum CompactionAction {
    /// Nothing needed, context is fine.
    None,
    /// Background summarization started.
    BackgroundStarted { trigger: String },
    /// Emergency hard compact performed. Contains number of messages dropped.
    HardCompacted(usize),
}

/// Stats about compaction state
#[derive(Debug, Clone)]
pub struct CompactionStats {
    pub total_turns: usize,
    pub active_messages: usize,
    pub has_summary: bool,
    pub is_compacting: bool,
    pub token_estimate: usize,
    pub effective_tokens: usize,
    pub observed_input_tokens: Option<u64>,
    pub context_usage: f32,
}

pub fn compacted_summary_text_block(summary: &str) -> String {
    format!("## Previous Conversation Summary\n\n{}\n\n---\n\n", summary)
}

pub fn build_compaction_prompt(
    messages: &[Message],
    existing_summary: Option<&Summary>,
    max_prompt_chars: usize,
) -> String {
    let mut conversation_text = build_compaction_conversation_text(messages, existing_summary);
    let overhead = SUMMARY_PROMPT.len() + 50;
    if conversation_text.len() + overhead > max_prompt_chars && max_prompt_chars > overhead {
        let budget = max_prompt_chars - overhead;
        conversation_text = truncate_str_boundary(&conversation_text, budget).to_string();
        conversation_text.push_str("\n\n... [earlier conversation truncated to fit context window]\n");
    }
    format!("{}\n\n---\n\n{}", conversation_text, SUMMARY_PROMPT)
}

pub fn build_compaction_conversation_text(messages: &[Message], existing_summary: Option<&Summary>) -> String {
    let mut conversation_text = String::new();
    if let Some(summary) = existing_summary {
        conversation_text.push_str("## Previous Summary\n\n");
        conversation_text.push_str(&summary.text);
        conversation_text.push_str("\n\n## New Conversation\n\n");
    }

    for msg in messages {
        let role_str = match msg.role {
            Role::User => "User",
            Role::Assistant => "Assistant",
        };
        conversation_text.push_str(&format!("**{}:**\n", role_str));
        // Provider-native search call inputs, so a result can name its query.
        let mut native_call_inputs: std::collections::HashMap<String, serde_json::Value> =
            std::collections::HashMap::new();
        for block in &msg.content {
            match block {
                ContentBlock::ProviderNative { provider, item } => {
                    use horon_agent_message_types::provider_native;
                    let Some(display) = provider_native::provider_native_display(provider, item) else {
                        continue;
                    };
                    if display.output.is_none() {
                        if let Some(input) = display.input {
                            native_call_inputs.insert(display.id, input);
                        }
                        continue;
                    }
                    if let Some(text) = provider_native::provider_native_text_fallback(
                        provider,
                        item,
                        native_call_inputs.get(&display.id),
                    ) {
                        let truncated = if text.len() > 500 {
                            format!("{}... (truncated)", truncate_str_boundary(&text, 500))
                        } else {
                            text
                        };
                        conversation_text.push_str(&format!("[Result: {}]\n", truncated));
                    }
                }
                ContentBlock::Text { text, .. } => {
                    conversation_text.push_str(text);
                    conversation_text.push('\n');
                }
                ContentBlock::ToolUse { name, input, .. } => {
                    conversation_text.push_str(&format!("[Tool: {} - {}]\n", name, input));
                }
                ContentBlock::ToolResult { content, .. } => {
                    let truncated = if content.len() > 500 {
                        format!("{}... (truncated)", truncate_str_boundary(content, 500))
                    } else {
                        content.clone()
                    };
                    conversation_text.push_str(&format!("[Result: {}]\n", truncated));
                }
                ContentBlock::Reasoning { .. }
                | ContentBlock::ReasoningTrace { .. }
                | ContentBlock::AnthropicThinking { .. }
                | ContentBlock::OpenAIReasoning { .. }
                | ContentBlock::ToolReference { .. } => {}
                ContentBlock::Image { .. } => conversation_text.push_str("[Image]\n"),
                ContentBlock::Audio { .. } => conversation_text.push_str("[audio]\n"),
                ContentBlock::OpenAICompaction { .. } => conversation_text.push_str("[OpenAI native compaction]\n"),
                a2ui @ ContentBlock::A2ui { .. } => {
                    if let Some(summary) = a2ui.a2ui_model_summary() {
                        conversation_text.push_str(&format!("{summary}\n"));
                    }
                }
            }
        }
        conversation_text.push('\n');
    }
    conversation_text
}

pub fn truncate_str_boundary(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes.min(value.len());
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

pub fn mean_embedding(embeddings: &[&Vec<f32>], dim: usize) -> Vec<f32> {
    let mut mean = vec![0f32; dim];
    for emb in embeddings {
        for (i, v) in emb.iter().enumerate() {
            if i < dim {
                mean[i] += v;
            }
        }
    }
    let n = embeddings.len().max(1) as f32;
    for v in &mut mean {
        *v /= n;
    }
    let norm: f32 = mean.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for v in &mut mean {
            *v /= norm;
        }
    }
    mean
}

/// Find a safe compaction cutoff that does not leave kept tool results without
/// their corresponding tool calls.
pub fn safe_compaction_cutoff(messages: &[Message], initial_cutoff: usize) -> usize {
    safe_cutoff_by(messages, initial_cutoff, |message| message)
}

pub fn safe_cutoff_by<T>(items: &[T], initial_cutoff: usize, message: impl Fn(&T) -> &Message) -> usize {
    let mut missing = HashSet::new();
    for (index, item) in items.iter().enumerate().rev() {
        if index < initial_cutoff && missing.is_empty() {
            return index + 1;
        }
        for block in message(item).content.iter().rev() {
            match block {
                ContentBlock::ToolResult { tool_use_id, .. } => {
                    missing.insert(tool_use_id.as_str());
                }
                ContentBlock::ToolUse { id, .. } => {
                    missing.remove(id.as_str());
                }
                _ => {}
            }
        }
    }
    0
}

pub fn message_char_count(msg: &Message) -> usize {
    content_char_count(&msg.content)
}

/// Token cost of one message: the script-aware price of its content plus one
/// token of per-message framing.
///
/// This is the unit the recent-tail cutoff, the projection budget and the
/// compaction estimate count in. [`message_char_count`] still exists for
/// callers that report sizes in characters; the two are never converted into
/// each other.
pub fn message_token_count(msg: &Message) -> usize {
    message_token_count_for_family(msg, TokenFamily::O200k)
}

/// [`message_token_count`] priced for `family`.
///
/// The pipeline estimates for o200k, the vocabulary current models use. cl100k
/// is exposed because it spends close to one token per Hangul syllable: a
/// caller that knows its provider is Claude-family can charge the same message
/// higher instead of inheriting the o200k number.
pub fn message_token_count_for_family(msg: &Message, family: TokenFamily) -> usize {
    content_token_count_for_family(&msg.content, family) + 1
}

/// Token cost of a message's content blocks, without the per-message framing.
///
/// Text is priced by the content-aware estimator, which reads the script mix.
/// An image keeps its flat [`IMAGE_TOKEN_COST`], because providers bill it by
/// resolution rather than by the length of its base64 payload.
pub fn content_token_count(content: &[ContentBlock]) -> usize {
    content_token_count_for_family(content, TokenFamily::O200k)
}

fn content_token_count_for_family(content: &[ContentBlock], family: TokenFamily) -> usize {
    content.iter().map(|block| block_token_count(block, family)).sum()
}

fn block_token_count(block: &ContentBlock, family: TokenFamily) -> usize {
    match block {
        ContentBlock::Text { text, .. } => estimate_tokens_for_family(text, family),
        ContentBlock::Reasoning { text } => estimate_tokens_for_family(text, family),
        ContentBlock::ReasoningTrace { text } => estimate_tokens_for_family(text, family),
        ContentBlock::AnthropicThinking { thinking, signature } => {
            estimate_tokens_for_family(thinking, family) + estimate_tokens_for_family(signature, family)
        }
        ContentBlock::OpenAIReasoning {
            id,
            summary,
            encrypted_content,
            status,
        } => {
            estimate_tokens_for_family(id, family)
                + summary
                    .iter()
                    .map(|part| estimate_tokens_for_family(part, family))
                    .sum::<usize>()
                + encrypted_content
                    .as_deref()
                    .map(|text| estimate_tokens_for_family(text, family))
                    .unwrap_or(0)
                + status
                    .as_deref()
                    .map(|text| estimate_tokens_for_family(text, family))
                    .unwrap_or(0)
        }
        ContentBlock::ToolUse { input, .. } => estimate_tokens_for_family(&input.to_string(), family),
        ContentBlock::ToolResult { content, .. } => estimate_tokens_for_family(content, family),
        // An image or audio clip is charged by attachment, not by transport
        // length, so both keep a flat cost that the estimator cannot move.
        // See IMAGE_TOKEN_COST.
        ContentBlock::Image { .. } | ContentBlock::Audio { .. } => IMAGE_TOKEN_COST,
        ContentBlock::OpenAICompaction { encrypted_content, .. } => {
            estimate_tokens_for_family(encrypted_content, family)
        }
        ContentBlock::ToolReference { tool_name, .. } => estimate_tokens_for_family(tool_name, family),
        ContentBlock::ProviderNative { item, .. } => estimate_tokens_for_family(&item.to_string(), family),
        a2ui @ ContentBlock::A2ui { .. } => a2ui
            .a2ui_model_summary()
            .as_deref()
            .map_or(0, |summary| estimate_tokens_for_family(summary, family)),
    }
}

pub fn content_char_count(content: &[ContentBlock]) -> usize {
    content
        .iter()
        .map(|block| match block {
            ContentBlock::Text { text, .. } => text.len(),
            ContentBlock::Reasoning { text } => text.len(),
            ContentBlock::ReasoningTrace { text } => text.len(),
            ContentBlock::AnthropicThinking { thinking, signature } => thinking.len() + signature.len(),
            ContentBlock::OpenAIReasoning {
                id,
                summary,
                encrypted_content,
                status,
            } => {
                id.len()
                    + summary.iter().map(String::len).sum::<usize>()
                    + encrypted_content.as_ref().map(String::len).unwrap_or(0)
                    + status.as_ref().map(String::len).unwrap_or(0)
            }
            ContentBlock::ToolUse { input, .. } => input.to_string().len() + 50,
            ContentBlock::ToolResult { content, .. } => content.len() + 20,
            // Charge a flat token cost for images instead of the raw base64
            // payload length. See IMAGE_TOKEN_COST: counting base64 length here
            // overestimates context by ~100x and triggers spurious repeated
            // compactions.
            ContentBlock::Image { .. } | ContentBlock::Audio { .. } => IMAGE_TOKEN_COST * CHARS_PER_TOKEN_UPPER_BOUND,
            ContentBlock::OpenAICompaction { encrypted_content, .. } => encrypted_content.len(),
            // The provider expands a reference into the full definition, but
            // that definition is already accounted for by the tool catalog.
            ContentBlock::ToolReference { tool_name, .. } => tool_name.len() + 20,
            // Search results are billed as input tokens on replay; the raw JSON
            // (mostly encrypted page content) is a reasonable size proxy.
            ContentBlock::ProviderNative { item, .. } => item.to_string().len(),
            ContentBlock::A2ui {
                envelopes,
                fallback_text,
            } => envelopes.iter().map(json_len).sum::<usize>() + fallback_text.as_deref().map_or(0, str::len),
        })
        .sum()
}

pub fn summary_payload_char_count(summary: &Summary) -> usize {
    if !summary.native_window.is_empty() {
        // A retained window is replayed item by item; its JSON is the payload
        // the provider charges for, not the (empty) human summary.
        return summary.native_window.iter().map(json_len).sum();
    }
    summary
        .openai_encrypted_content
        .as_ref()
        .map(|value| value.len())
        .unwrap_or_else(|| summary.text.len())
}

fn json_len(value: &serde_json::Value) -> usize {
    value.to_string().len()
}

/// Token cost of raw text, priced by the estimator the pipeline measures with.
///
/// Callers holding text without a [`Message`] or [`Summary`] wrapper — a summary
/// being assembled, a prompt fragment — use this instead of dividing a byte
/// count by four.
pub fn estimate_text_tokens(text: &str) -> usize {
    estimate_tokens(text)
}

/// Tokens the summary occupies when it is replayed into the request.
pub fn summary_payload_token_count(summary: &Summary) -> usize {
    if !summary.native_window.is_empty() {
        // A retained window is replayed item by item; its JSON is the payload
        // the provider charges for, not the (empty) human summary.
        return summary
            .native_window
            .iter()
            .map(|item| estimate_text_tokens(&item.to_string()))
            .sum();
    }
    match summary.openai_encrypted_content.as_deref() {
        Some(value) => estimate_text_tokens(value),
        None => estimate_text_tokens(&summary.text),
    }
}

pub fn estimate_compaction_tokens(
    summary: Option<&Summary>,
    active_message_chars: usize,
    token_budget: usize,
) -> usize {
    let summary_chars = summary.map(summary_payload_char_count).unwrap_or(0);
    estimate_compaction_tokens_from_chars(summary_chars + active_message_chars, token_budget)
}

/// Best-effort context size (tokens) from a provider usage report.
///
/// Providers disagree on what `input_tokens` means:
/// - **Split accounting** (Anthropic-style): `input_tokens` is only the
///   *uncached* remainder; cache reads/writes are separate counters, so the
///   real context size is `input + cache_read + cache_creation`.
/// - **Subset accounting** (OpenAI-style): `input_tokens` (`prompt_tokens`)
///   already includes cached tokens; `cached_tokens` is a subset and must NOT
///   be added again.
///
/// This is the single source of truth for that heuristic. Both the sidebar
/// context figure and the compaction manager's observed-token feed must use it
/// so the two never disagree (issue #441). When in doubt, avoid over-counting
/// unless there is strong evidence of split accounting.
pub fn effective_context_tokens_from_usage(
    provider_name: &str,
    input_tokens: u64,
    cache_read_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
) -> u64 {
    effective_context_tokens_from_usage_with(
        provider_name,
        None,
        input_tokens,
        cache_read_input_tokens,
        cache_creation_input_tokens,
    )
}

/// The same, with the backend stating whether its usage is inclusive.
///
/// `inclusive` is `Some(true)` for a backend whose reported input already contains the
/// cached slices, `Some(false)` for one that reports the uncached remainder, and `None`
/// when the class does not say and the name-based heuristic must decide.
pub fn effective_context_tokens_from_usage_with(
    provider_name: &str,
    inclusive: Option<bool>,
    input_tokens: u64,
    cache_read_input_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
) -> u64 {
    let cache_read = cache_read_input_tokens.unwrap_or(0);
    let cache_creation = cache_creation_input_tokens.unwrap_or(0);
    let provider_name = provider_name.to_lowercase();

    // A backend that states its own accounting is believed over the name: a plugin
    // backend carries the Responses shape under a plugin id the name list cannot know.
    if inclusive == Some(true) {
        return input_tokens;
    }

    // Subset accounting: the reported input already contains the cached slices, so
    // adding them again double counts. A write is not a split signal here either; these
    // providers report writes inside the input just like reads.
    const SUBSET_PROVIDERS: &[&str] = &[
        "openai",
        "codex",
        "deepseek",
        "xai",
        "grok",
        "kimi",
        "qwen",
        "openrouter",
        "command-code",
        "nous",
        "github-copilot",
    ];
    if SUBSET_PROVIDERS.iter().any(|name| provider_name.contains(name)) {
        return input_tokens;
    }

    let split_cache_accounting = provider_name.contains("anthropic")
        || provider_name.contains("claude")
        || cache_creation > 0
        || cache_read > input_tokens;

    if split_cache_accounting {
        input_tokens.saturating_add(cache_read).saturating_add(cache_creation)
    } else {
        input_tokens
    }
}

/// Context size in tokens for a summary plus the messages that stay verbatim.
///
/// This is the pipeline's own measurement: every message is priced by
/// [`message_token_count`], the summary by the payload it replays, and the
/// system prompt with the tool catalog by [`SYSTEM_OVERHEAD_TOKENS`].
pub fn estimate_compaction_tokens_from_text(
    summary: Option<&Summary>,
    messages: &[Message],
    token_budget: usize,
) -> usize {
    let summary_tokens = summary.map(summary_payload_token_count).unwrap_or(0);
    let message_tokens: usize = messages.iter().map(message_token_count).sum();
    estimate_compaction_tokens_from_parts(summary_tokens, message_tokens, token_budget)
}

/// Context size in tokens from parts that were already measured.
///
/// For a caller that holds a summary as text rather than as a [`Summary`], or
/// that has already summed its messages: the same overhead rule applies, so the
/// entry points never disagree about the non-message part of a request.
pub fn estimate_compaction_tokens_from_parts(
    summary_tokens: usize,
    message_tokens: usize,
    token_budget: usize,
) -> usize {
    summary_tokens + message_tokens + system_overhead_tokens(token_budget)
}

/// Legacy character-count entry point.
///
/// A character count carries no script information, so this path keeps dividing
/// by [`CHARS_PER_TOKEN_UPPER_BOUND`] and undercounts Korean the way the whole
/// pipeline used to. It stays for callers that hold only a count; anything
/// holding the messages calls [`estimate_compaction_tokens_from_text`].
pub fn estimate_compaction_tokens_from_chars(total_chars: usize, token_budget: usize) -> usize {
    total_chars / CHARS_PER_TOKEN_UPPER_BOUND + system_overhead_tokens(token_budget)
}

/// Overhead the system prompt and tool definitions add to every request.
///
/// They are not in the message list but do count toward the context limit. The
/// overhead is scaled to the budget so tests with tiny budgets are not dominated
/// by a constant they never send.
fn system_overhead_tokens(token_budget: usize) -> usize {
    if token_budget >= DEFAULT_TOKEN_BUDGET / 2 {
        SYSTEM_OVERHEAD_TOKENS
    } else {
        0
    }
}

pub fn semantic_goal_text(messages: &[Message]) -> String {
    let mut text = String::new();
    for msg in messages {
        for block in &msg.content {
            match block {
                ContentBlock::Text { text: block_text, .. } => push_semantic_excerpt(&mut text, block_text, 200),
                ContentBlock::ToolResult { content, .. } => push_semantic_excerpt(&mut text, content, 100),
                _ => {}
            }
        }
    }
    text
}

pub fn semantic_message_text(msg: &Message) -> String {
    let mut text = String::new();
    for block in &msg.content {
        if let ContentBlock::Text { text: block_text, .. } = block {
            push_semantic_excerpt(&mut text, block_text, EMBED_MAX_CHARS_PER_MSG);
        }
    }
    text
}

pub fn push_semantic_excerpt(target: &mut String, source: &str, max_chars: usize) {
    if source.is_empty() {
        return;
    }
    if !target.is_empty() {
        target.push(' ');
    }
    target.extend(source.chars().take(max_chars));
}

pub fn semantic_cache_key(text: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

pub fn build_emergency_summary_text(
    existing_summary: Option<&str>,
    dropped_count: usize,
    pre_tokens: u64,
    token_budget: usize,
    dropped_messages: &[Message],
) -> String {
    let mut summary_parts: Vec<String> = Vec::new();

    if let Some(existing) = existing_summary
        && !existing.is_empty()
    {
        summary_parts.push(existing.to_string());
    }

    summary_parts.push(format!(
        "**[Emergency compaction]**: {} messages were dropped to recover from context overflow. \
         The conversation had ~{}k tokens which exceeded the {}k limit.",
        dropped_count,
        pre_tokens / 1000,
        token_budget / 1000,
    ));

    let mut file_mentions = Vec::new();
    let mut tool_names = HashSet::new();
    for msg in dropped_messages {
        collect_emergency_summary_hints(msg, &mut tool_names, &mut file_mentions);
    }

    if !tool_names.is_empty() {
        let mut tools: Vec<_> = tool_names.into_iter().collect();
        tools.sort();
        summary_parts.push(format!("Tools used: {}", tools.join(", ")));
    }

    file_mentions.sort();
    file_mentions.dedup();
    if !file_mentions.is_empty() {
        file_mentions.truncate(30);
        summary_parts.push(format!("Files referenced: {}", file_mentions.join(", ")));
    }

    summary_parts.join("\n\n")
}

fn collect_emergency_summary_hints(msg: &Message, tool_names: &mut HashSet<String>, file_mentions: &mut Vec<String>) {
    for block in &msg.content {
        match block {
            ContentBlock::ToolUse { name, .. } => {
                tool_names.insert(name.clone());
            }
            ContentBlock::Text { text, .. } => {
                extract_file_mentions(text, file_mentions);
            }
            _ => {}
        }
    }
}

pub fn extract_file_mentions(text: &str, file_mentions: &mut Vec<String>) {
    for word in text.split_whitespace() {
        if looks_like_file_reference(word) {
            let cleaned = clean_file_reference(word);
            if !cleaned.is_empty() {
                file_mentions.push(cleaned.to_string());
            }
        }
    }
}

pub fn looks_like_file_reference(word: &str) -> bool {
    (word.contains('/') || word.contains('.'))
        && word.len() > 3
        && word.len() < 120
        && !word.starts_with("http")
        && (word.contains(".rs")
            || word.contains(".ts")
            || word.contains(".py")
            || word.contains(".toml")
            || word.contains(".json")
            || word.starts_with("src/")
            || word.starts_with("./"))
}

pub fn clean_file_reference(word: &str) -> &str {
    word.trim_matches(|c: char| !c.is_alphanumeric() && c != '/' && c != '.' && c != '_' && c != '-')
}

/// Whether a provider error is a deterministic rejection of an inline image
/// (a 400 `invalid_request_error` naming an image block: unsupported
/// `media_type`, undecodable data, dimension or animation limits). The same
/// history would be rejected on every retry, so the agent strips images and
/// retries once instead of leaving the session permanently broken (#1712).
pub fn is_image_rejection_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    if is_request_payload_too_large_error(&lower) {
        return false;
    }
    let names_image_block = lower.contains(".image.source")
        || lower.contains(".image.")
        || lower.contains("image.source")
        || lower.contains("could not process image")
        || lower.contains("invalid image")
        || lower.contains("unsupported image")
        || lower.contains("image_parse_error")
        || lower.contains("invalid_image");
    let is_client_rejection = lower.contains("invalid_request_error")
        || lower.contains("invalid_image")
        || lower.contains("image_parse_error")
        || contains_independent_status_code(&lower, "400");
    names_image_block && is_client_rejection
}

/// Replace every inline image with a short text note. Used after a provider
/// rejected an image so the retried request carries none. Returns the number
/// of images replaced.
pub fn strip_all_images_in_contents(contents: &mut [&mut Vec<ContentBlock>]) -> usize {
    let mut stripped = 0;
    for content in contents.iter_mut() {
        for block in content.iter_mut() {
            let note = match block {
                ContentBlock::Image { media_type, .. } => format!(
                    "[Image omitted: the provider rejected an image in this conversation (media_type={media_type}). Re-open or re-screenshot it in PNG/JPEG if visual details are needed.]"
                ),
                ContentBlock::Audio { format, .. } => format!(
                    "[Audio omitted: the provider rejected an audio clip in this conversation (format={format}). Record or attach it again if it is needed.]"
                ),
                _ => continue,
            };
            *block = ContentBlock::Text {
                text: note,
                cache_control: None,
            };
            stripped += 1;
        }
    }
    stripped
}

/// Strip oversized inline images from `messages`, oldest-first, until the total
/// remaining base64 image payload fits within `target_total_chars`.
///
/// Unlike [`emergency_truncate_large_payloads`] (which is driven by the token
/// budget and replaces *every* image past a tiny per-image cap), this is the
/// byte-size recovery path for HTTP 413 "request too large" errors: it preserves
/// as many of the most recent images as the request size budget allows and only
/// drops the older ones. Each stripped image is replaced with a text marker so
/// the model still knows an image existed and where to recover it from.
///
/// Returns the number of images that were replaced with text markers.
pub fn emergency_strip_large_images(messages: &mut [Message], target_total_chars: usize) -> usize {
    let mut contents: Vec<&mut Vec<ContentBlock>> = messages.iter_mut().map(|m| &mut m.content).collect();
    strip_large_images_in_contents(&mut contents, target_total_chars)
}

/// Core of [`emergency_strip_large_images`], operating directly on a slice of
/// content-block vectors so it can be reused for both provider `Message`s and
/// the session's stored-message representation (which share `ContentBlock`).
pub fn strip_large_images_in_contents(contents: &mut [&mut Vec<ContentBlock>], target_total_chars: usize) -> usize {
    // Collect (content_index, block_index, payload_len) for every inline image
    // or audio clip, in transcript order (oldest first).
    let mut images: Vec<(usize, usize, usize)> = Vec::new();
    let mut total: usize = 0;
    for (ci, content) in contents.iter().enumerate() {
        for (bi, block) in content.iter().enumerate() {
            if let Some(len) = inline_attachment_len(block) {
                images.push((ci, bi, len));
                total = total.saturating_add(len);
            }
        }
    }

    if total <= target_total_chars {
        return 0;
    }

    let mut stripped = 0;
    // Drop oldest images first until we're under budget (always keep trying even
    // if a single huge recent image alone exceeds the budget — better to ship a
    // request the provider might still trim than to give up entirely).
    for (ci, bi, payload_len) in images {
        if total <= target_total_chars {
            break;
        }
        let block = &mut contents[ci][bi];
        let note = match block {
            ContentBlock::Image { media_type, .. } => format!(
                "[Image omitted during request-size recovery: media_type={media_type}, original_base64_chars={payload_len}. The request body exceeded the provider size limit; older images were dropped. Rely on adjacent browser/tool text, screenshots saved to disk, or re-open/re-screenshot if visual details are needed.]"
            ),
            ContentBlock::Audio { format, .. } => format!(
                "[Audio omitted during request-size recovery: format={format}, original_base64_chars={payload_len}. The request body exceeded the provider size limit; older audio clips were dropped.]"
            ),
            _ => continue,
        };
        *block = ContentBlock::Text {
            text: note,
            cache_control: None,
        };
        total = total.saturating_sub(payload_len);
        stripped += 1;
    }

    stripped
}

/// Inline attachment payload length: images and audio clips both live in the
/// request body as base64 and are trimmed together when the body is too large.
fn inline_attachment_len(block: &ContentBlock) -> Option<usize> {
    match block {
        ContentBlock::Image { data, .. } | ContentBlock::Audio { data, .. } => Some(data.len()),
        _ => None,
    }
}

/// Inline tool-result images (`read`) are decayed once the transcript holds
/// more than this many of them. See
/// [`decay_old_tool_images_in_contents`].
pub const TOOL_IMAGE_DECAY_TRIGGER_COUNT: usize = 12;

/// Inline tool-result images are also decayed once their combined base64
/// payload exceeds this many characters.
pub const TOOL_IMAGE_DECAY_TRIGGER_CHARS: usize = 48 * 1024 * 1024;

/// After decay, at most this many of the newest tool-result images keep their
/// inline data. The gap to the trigger count is hysteresis: decay rewrites
/// older messages (invalidating provider prompt caches and forcing a full
/// snapshot write), so it only runs every few images instead of on each.
pub const TOOL_IMAGE_DECAY_KEEP_COUNT: usize = 6;

/// After decay, the retained tool-result images fit within this many base64
/// characters, except that the newest image is always kept regardless of size.
pub const TOOL_IMAGE_DECAY_KEEP_CHARS: usize = 24 * 1024 * 1024;

/// Bound the inline image payload that tool results (images returned by
/// `read`) accumulate in a transcript.
///
/// Only images in messages that carry a `ToolResult` are considered, so images
/// the user pasted are untouched. Nothing happens until the tool images exceed
/// [`TOOL_IMAGE_DECAY_TRIGGER_COUNT`] or [`TOOL_IMAGE_DECAY_TRIGGER_CHARS`].
/// Then every tool image except the newest [`TOOL_IMAGE_DECAY_KEEP_COUNT`]
/// (that also fit within [`TOOL_IMAGE_DECAY_KEEP_CHARS`]) is replaced with a
/// short text marker. The newest image always survives so the model still sees
/// the image it just asked for.
///
/// Returns the number of images replaced.
pub fn decay_old_tool_images_in_contents(contents: &mut [&mut Vec<ContentBlock>]) -> usize {
    let mut images: Vec<(usize, usize, usize)> = Vec::new();
    let mut total: usize = 0;
    for (ci, content) in contents.iter().enumerate() {
        if !content
            .iter()
            .any(|block| matches!(block, ContentBlock::ToolResult { .. }))
        {
            continue;
        }
        for (bi, block) in content.iter().enumerate() {
            if let ContentBlock::Image { data, .. } = block {
                images.push((ci, bi, data.len()));
                total = total.saturating_add(data.len());
            }
        }
    }

    if images.len() <= TOOL_IMAGE_DECAY_TRIGGER_COUNT && total <= TOOL_IMAGE_DECAY_TRIGGER_CHARS {
        return 0;
    }

    let mut kept_count = 0usize;
    let mut kept_chars = 0usize;
    let mut stripped = 0usize;
    for (ci, bi, payload_len) in images.into_iter().rev() {
        let keep = kept_count == 0
            || (kept_count < TOOL_IMAGE_DECAY_KEEP_COUNT
                && kept_chars.saturating_add(payload_len) <= TOOL_IMAGE_DECAY_KEEP_CHARS);
        if keep {
            kept_count += 1;
            kept_chars = kept_chars.saturating_add(payload_len);
            continue;
        }
        let block = &mut contents[ci][bi];
        if let ContentBlock::Image { media_type, data } = block {
            let text = format!(
                "[Older tool screenshot omitted from history to bound transcript size: media_type={media_type}, original_base64_chars={}. Rely on adjacent tool text, or take a new screenshot if visual details are needed.]",
                data.len()
            );
            *block = ContentBlock::Text {
                text,
                cache_control: None,
            };
            stripped += 1;
        }
    }
    stripped
}

mod emergency_truncate;
pub use emergency_truncate::{
    EMERGENCY_SIGNAL_LINE_MAX_BYTES, EMERGENCY_SIGNAL_MAX_LINES, EMERGENCY_SIGNAL_TOTAL_MAX_BYTES,
    emergency_truncate_large_payloads, emergency_truncate_tool_results, emergency_truncated_tool_result,
    tail_str_boundary,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_cutoff_keeps_tool_use_with_tool_result() {
        let tool_use = Message {
            role: Role::Assistant,
            content: vec![ContentBlock::ToolUse {
                id: "call_1".to_string(),
                name: "read".to_string(),
                input: serde_json::json!({"file":"src/lib.rs"}),
                thought_signature: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        };
        let tool_result = Message {
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: "call_1".to_string(),
                content: "ok".to_string(),
                is_error: None,
                verdict: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        };
        let messages = vec![Message::user("old"), tool_use, tool_result, Message::user("new")];

        assert_eq!(safe_compaction_cutoff(&messages, 2), 1);
    }
}

#[cfg(test)]
mod compaction_policy_tests {
    use super::*;

    #[test]
    fn compaction_policy_context_accounting_is_conservative() {
        assert_eq!(conservative_context_tokens(10_000, Some(12_000)), 12_000);
        assert_eq!(conservative_context_tokens(12_000, Some(10_000)), 12_000);
        assert_eq!(conservative_context_tokens(10_000, None), 10_000);
        // Cache-hit tokens are part of the context, never subtracted.
        assert_eq!(
            effective_context_tokens_from_usage("openai", 400_000, Some(390_000), None),
            400_000
        );
        assert_eq!(
            effective_context_tokens_from_usage("anthropic", 10_000, Some(300_000), Some(5_000)),
            315_000
        );
    }
}
