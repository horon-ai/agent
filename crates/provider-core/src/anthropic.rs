/// Claude Code OAuth beta headers used by the Anthropic transport.
pub const ANTHROPIC_OAUTH_BETA_HEADERS: &str = "claude-code-20250219,oauth-2025-04-20,interleaved-thinking-2025-05-14,context-management-2025-06-27,prompt-caching-scope-2026-01-05,advisor-tool-2026-03-01,advanced-tool-use-2025-11-20,effort-2025-11-24";

/// Claude Code OAuth beta headers with Anthropic's explicit 1M context beta.
pub const ANTHROPIC_OAUTH_BETA_HEADERS_1M: &str = "claude-code-20250219,oauth-2025-04-20,interleaved-thinking-2025-05-14,context-management-2025-06-27,prompt-caching-scope-2026-01-05,advisor-tool-2026-03-01,advanced-tool-use-2025-11-20,effort-2025-11-24,context-1m-2025-08-07";

/// How a Claude model exposes its 1M-token long-context window.
///
/// These classifications were verified against the live Anthropic API on a
/// Claude subscription (raw 250K-token requests): the catalog's
/// `max_input_tokens` field is not a reliable signal because it over-advertises
/// 1M for models that are still hard-capped at 200K (e.g. `claude-sonnet-4-5`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnthropicContextMode {
    /// 1M input window available by default, no beta header or `[1m]` opt-in
    /// needed (e.g. `claude-opus-4-8`, `claude-opus-4-7`).
    Native1M,
    /// 200K by default; 1M available as an opt-in via the `context-1m` beta
    /// header (the `[1m]` suffix), which may require usage credits
    /// (e.g. `claude-opus-4-6`, `claude-sonnet-4-6`).
    OptIn1M,
    /// 200K input window, with no 1M path (e.g. `claude-opus-4-5`,
    /// `claude-sonnet-4-5`, `claude-haiku-4-5`).
    Standard,
}

impl AnthropicContextMode {
    /// The default context window (in tokens) for this mode, i.e. what a request
    /// gets without opting in to the 1M beta.
    pub fn default_context_window(self) -> usize {
        match self {
            AnthropicContextMode::Native1M => 1_000_000,
            AnthropicContextMode::OptIn1M | AnthropicContextMode::Standard => 200_000,
        }
    }

    /// The context window (in tokens) when the 1M long-context path is engaged
    /// (the `[1m]` suffix). For `Standard` models there is no 1M path, so this is
    /// the same as the default.
    pub fn long_context_window(self) -> usize {
        match self {
            AnthropicContextMode::Native1M => 1_000_000,
            // Anthropic's opt-in beta advertises a 1,048,576-token window.
            AnthropicContextMode::OptIn1M => 1_048_576,
            AnthropicContextMode::Standard => 200_000,
        }
    }

    /// Whether this model has any 1M long-context path at all (native or opt-in).
    pub fn has_1m_window(self) -> bool {
        !matches!(self, AnthropicContextMode::Standard)
    }

    /// Whether horon-agent should surface a distinct `[1m]` picker alias for this model.
    /// Only opt-in models benefit, native-1M models already use 1M by default so
    /// a `[1m]` alias would be a redundant duplicate.
    pub fn exposes_1m_alias(self) -> bool {
        matches!(self, AnthropicContextMode::OptIn1M)
    }
}

/// Classify how a Claude model exposes long context. Accepts both canonical
/// (`claude-opus-4-8`) and dotted (`claude-opus-4.8`) forms, with or without a
/// trailing `[1m]` suffix.
///
/// Known generations are pinned to behavior verified against the live API.
/// Unknown *future* generations are classified by parsed family/version rather
/// than a hardcoded prefix list, and default optimistically to `Native1M` from
/// version 5 on. Failing closed at 200K is the worse error: it silently
/// under-reports the context meter and shrinks compaction budgets ~5x with no
/// diagnostic (issues #450, #577, #578).
pub fn anthropic_context_mode(model: &str) -> AnthropicContextMode {
    let base = normalized_claude_caps_key(model);
    if !base.starts_with("claude") {
        return AnthropicContextMode::Standard;
    }
    let (family, version) = parse_claude_family_version(&base);
    let Some(version) = version else {
        return AnthropicContextMode::Standard;
    };

    match family {
        // Opus/Sonnet: 4.7+ and 5+ are native 1M; 4.6 opts in via the
        // context-1m beta; 4.5 and older are hard-capped at 200K.
        Some("opus") | Some("sonnet") => {
            if version >= (4, 7) {
                AnthropicContextMode::Native1M
            } else if version == (4, 6) {
                AnthropicContextMode::OptIn1M
            } else {
                AnthropicContextMode::Standard
            }
        }
        // Haiku 4.5 is 200K. Newer small models are covered by the
        // version-5 optimistic default below.
        Some("haiku") if version < (5, 0) => AnthropicContextMode::Standard,
        // Optimistic default for new generations (Fable 5, Haiku 5, future
        // families): assume native 1M from version 5 on.
        _ => {
            if version >= (5, 0) {
                AnthropicContextMode::Native1M
            } else {
                AnthropicContextMode::Standard
            }
        }
    }
}

/// Check if a model name explicitly requests 1M context via suffix
/// (for example `claude-opus-4-6[1m]`).
pub fn anthropic_is_1m_model(model: &str) -> bool {
    model.ends_with("[1m]")
}

/// Whether `model` looks like a Claude id with a parseable family/version, i.e.
/// one [`anthropic_context_mode`] can classify rather than guess about.
pub fn claude_id_has_parseable_version(model: &str) -> bool {
    let base = normalized_claude_caps_key(model);
    base.starts_with("claude") && parse_claude_family_version(&base).1.is_some()
}

/// Whether [`anthropic_context_mode`]'s answer for `model` comes from a
/// generation whose long-context behavior was verified against the live
/// Anthropic API or official model specifications, rather than the optimistic
/// default for new generations.
///
/// Callers use this to decide precedence: a verified classification beats the
/// live catalog (whose `max_input_tokens` over-advertises 1M for 200K-capped
/// models), while an unverified one should yield to catalog/config data and be
/// used only as a last resort instead of the 200K default.
pub fn anthropic_context_mode_is_verified(model: &str) -> bool {
    let base = normalized_claude_caps_key(model);
    let (family, version) = parse_claude_family_version(&base);
    let Some(version) = version else {
        return false;
    };
    match family {
        // Opus/Sonnet 3.x-4.8 and Sonnet 5 were probed with raw long-context
        // requests on a live subscription. Opus 5.5 is documented as native 1M.
        Some("opus") => version <= (4, 8) || version == (5, 5),
        Some("sonnet") => version <= (5, 0),
        Some("haiku") => version <= (4, 5),
        _ => false,
    }
}

/// Models whose adaptive thinking is mandatory. Match normalized versions, not
/// prefixes, so Opus 5 and Fable 5 keep their existing optional-thinking behavior.
/// Verified against the Opus 5.5 migration guide (2026-09-22).
pub fn anthropic_thinking_always_on(model: &str) -> bool {
    let base = normalized_claude_caps_key(model);
    if !base.starts_with("claude-") {
        return false;
    }
    matches!(
        parse_claude_family_version(&base),
        (Some("opus"), Some((5, 5))) | (Some("fable"), Some((5, 1)))
    )
}

/// Maximum output tokens Anthropic's synchronous Messages API accepts for a
/// model, per the published model comparison table.
///
/// This matters more than it looks. Adaptive-thinking models spend their output
/// budget on thinking *and* the visible tool call, so a budget that is too
/// small truncates mid-tool-call and silently ends an agent turn. horon-agent used a
/// flat 32K default for every Claude model, which cut long agentic turns on
/// models that actually allow 128K.
pub fn anthropic_max_output_tokens(model: &str) -> u32 {
    let base = normalized_claude_caps_key(model);
    if !base.starts_with("claude") {
        return 32_768;
    }
    match parse_claude_family_version(&base) {
        // Every generation from 5 on, and Opus/Sonnet from 4.6.
        (_, Some(version)) if version >= (5, 0) => 128_000,
        (Some("opus" | "sonnet"), Some(version)) if version >= (4, 6) => 128_000,
        (Some("fable" | "mythos"), _) => 128_000,
        (_, Some((4, 5))) => 64_000,
        // Older/unknown generations keep the conservative 32K horon-agent has always used.
        _ => 32_768,
    }
}

/// Check if a model explicitly requests 1M context via the `[1m]` suffix.
pub fn anthropic_effectively_1m(model: &str) -> bool {
    anthropic_is_1m_model(model)
}

/// Strip the `[1m]` suffix to get the actual API model name.
pub fn anthropic_strip_1m_suffix(model: &str) -> &str {
    crate::model_id::strip_long_context_suffix(model)
}

/// Get the OAuth beta header value appropriate for the model.
pub fn anthropic_oauth_beta_headers(model: &str) -> &'static str {
    if anthropic_is_1m_model(model) {
        ANTHROPIC_OAUTH_BETA_HEADERS_1M
    } else {
        ANTHROPIC_OAUTH_BETA_HEADERS
    }
}

/// How a Claude model exposes reasoning effort and thinking on the live
/// Messages API.
///
/// This is the single source of truth shared by the Anthropic runtime (request
/// building, `set_reasoning_effort` validation) and the TUI effort cycler, so
/// new models cannot drift between the two.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AnthropicReasoningCaps {
    /// Accepts `output_config: {effort}`.
    pub output_effort: bool,
    /// Accepts `thinking: {type: adaptive}`.
    pub adaptive_thinking: bool,
    /// Needs `thinking: {type: enabled, budget_tokens}` (manual budgets).
    pub manual_thinking: bool,
    /// Accepts the `xhigh` effort level.
    pub xhigh_effort: bool,
    /// Accepts the `max` effort level.
    pub max_effort: bool,
}

impl AnthropicReasoningCaps {
    /// Full modern ladder: `output_config` effort low..xhigh/max + adaptive thinking.
    const FULL: Self = Self {
        output_effort: true,
        adaptive_thinking: true,
        manual_thinking: false,
        xhigh_effort: true,
        max_effort: true,
    };
    /// `output_config` effort + adaptive thinking, but no `xhigh` level.
    const EFFORT_NO_XHIGH: Self = Self {
        output_effort: true,
        adaptive_thinking: true,
        manual_thinking: false,
        xhigh_effort: false,
        max_effort: true,
    };
    /// `output_config` effort with manual thinking budgets (Opus 4.5).
    const MANUAL_WITH_EFFORT: Self = Self {
        output_effort: true,
        adaptive_thinking: false,
        manual_thinking: true,
        xhigh_effort: false,
        max_effort: false,
    };
    /// Manual thinking budgets only (Claude 3.7 Sonnet).
    const MANUAL_ONLY: Self = Self {
        output_effort: false,
        adaptive_thinking: false,
        manual_thinking: true,
        xhigh_effort: false,
        max_effort: false,
    };
    const NONE: Self = Self {
        output_effort: false,
        adaptive_thinking: false,
        manual_thinking: false,
        xhigh_effort: false,
        max_effort: false,
    };

    /// Whether any reasoning-effort control is available at all.
    pub fn supports_reasoning_effort(self) -> bool {
        self.output_effort || self.manual_thinking
    }
}

/// Normalize a Claude id for capability matching: lowercase, `[1m]` and
/// `-YYYYMMDD` date suffixes stripped, dotted versions (`4.6`) dashed (`4-6`).
fn normalized_claude_caps_key(model: &str) -> String {
    let base = anthropic_strip_1m_suffix(model.trim())
        .to_ascii_lowercase()
        .replace('.', "-");
    crate::model_id::strip_date_suffix(&base).to_string()
}

/// Parse `(family, version)` from a normalized Claude id. Handles both
/// version-last (`claude-sonnet-4-6`) and version-first (`claude-3-7-sonnet`)
/// forms. A single version number means `.0` (`claude-sonnet-5` -> 5.0).
fn parse_claude_family_version(base: &str) -> (Option<&str>, Option<(u32, u32)>) {
    let mut family = None;
    let mut nums: Vec<u32> = Vec::new();
    for segment in base.split('-') {
        if segment == "claude" {
            continue;
        }
        if let Ok(num) = segment.parse::<u32>() {
            if nums.len() < 2 {
                nums.push(num);
            }
        } else if family.is_none() && segment.chars().all(|c| c.is_ascii_alphabetic()) {
            family = Some(segment);
        }
    }
    let version = match nums.as_slice() {
        [] => None,
        [major] => Some((*major, 0)),
        [major, minor, ..] => Some((*major, *minor)),
    };
    (family, version)
}

/// The family a Claude Code short name stands for: `sonnet`, `opus`, `haiku` or
/// `fable`, with or without `[1m]`.
pub fn claude_short_name(model: &str) -> Option<&'static str> {
    let name = anthropic_strip_1m_suffix(model.trim());
    ["sonnet", "opus", "haiku", "fable"]
        .into_iter()
        .find(|family| name.eq_ignore_ascii_case(family))
}

/// The newest Claude model of `family` in `offered`, however the provider
/// spells it (`anthropic/claude-sonnet-4.6`, `us.anthropic.claude-…-v1:0`).
pub fn newest_claude<'a>(family: &str, offered: &'a [String]) -> Option<&'a str> {
    newest_claude_matching(family, false, offered)
}

/// The newest Claude model in `offered` matching a Claude Code short name such
/// as `sonnet` or `opus[1m]`.
pub fn newest_claude_for<'a>(short_name: &str, offered: &'a [String]) -> Option<&'a str> {
    let trimmed = short_name.trim();
    let family = claude_short_name(trimmed)?;
    let prefer_1m = anthropic_strip_1m_suffix(trimmed).len() != trimmed.len();
    newest_claude_matching(family, prefer_1m, offered)
}

fn newest_claude_matching<'a>(family: &str, prefer_1m: bool, offered: &'a [String]) -> Option<&'a str> {
    let family = family.to_ascii_lowercase();
    let mut newest = None;
    for model in offered {
        if let Some(rank) = claude_model_rank(model, &family, prefer_1m)
            && newest.is_none_or(|(best, _)| rank > best)
        {
            newest = Some((rank, model.as_str()));
        }
    }
    newest.map(|(_, model)| model)
}

fn claude_model_rank(model: &str, family: &str, prefer_1m: bool) -> Option<(u16, u16, bool, u32, bool)> {
    let trimmed = model.trim();
    let stripped = anthropic_strip_1m_suffix(trimmed);
    let is_1m = stripped.len() != trimmed.len();
    let lower = stripped.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut claude_end = None;
    for (idx, _) in lower.match_indices("claude") {
        let before_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        let after = idx + "claude".len();
        let after_ok = after == bytes.len() || !bytes[after].is_ascii_alphanumeric();
        if before_ok && after_ok {
            claude_end = Some(after);
        }
    }
    let tail = &lower[claude_end?..];
    let tail_bytes = tail.as_bytes();
    let mut seen_family = false;
    let mut major: Option<u16> = None;
    let mut minor: Option<u16> = None;
    let mut date: Option<u32> = None;
    let mut version_closed = false;
    let mut idx = 0;
    while idx < tail_bytes.len() {
        let sep_start = idx;
        while idx < tail_bytes.len() && !tail_bytes[idx].is_ascii_alphanumeric() {
            idx += 1;
        }
        if idx >= tail_bytes.len() {
            break;
        }
        let has_tag_sep = tail_bytes[sep_start..idx].iter().any(|&b| b == b':' || b == b'@');
        let start = idx;
        while idx < tail_bytes.len() && tail_bytes[idx].is_ascii_alphanumeric() {
            idx += 1;
        }
        let tok = &tail[start..idx];
        if tok == family {
            seen_family = true;
            if major.is_some() {
                version_closed = true;
            }
        } else if tok.len() == 8 && tok.bytes().all(|b| b.is_ascii_digit()) {
            if date.is_none()
                && let Ok(parsed) = tok.parse::<u32>()
            {
                date = Some(parsed);
            }
            version_closed = true;
        } else if has_tag_sep || (tok.len() > 1 && tok.starts_with('v') && tok[1..].bytes().all(|b| b.is_ascii_digit()))
        {
            version_closed = true;
        } else if !version_closed
            && tok.len() <= 3
            && tok.bytes().all(|b| b.is_ascii_digit())
            && (tok.len() == 1 || !tok.starts_with('0'))
        {
            if let Ok(parsed) = tok.parse::<u16>() {
                if major.is_none() {
                    major = Some(parsed);
                } else if minor.is_none() {
                    minor = Some(parsed);
                } else {
                    version_closed = true;
                }
            }
        } else if major.is_some() {
            version_closed = true;
        }
    }
    seen_family.then_some((
        major.unwrap_or(0),
        minor.unwrap_or(0),
        date.is_none(),
        date.unwrap_or(0),
        is_1m == prefer_1m,
    ))
}

/// Reasoning-effort capabilities for a Claude model.
///
/// Known generations are pinned to what the live API accepts (verified live
/// 2026-07-01 for Fable 5 / Opus 4.x, 2026-07-07 for Sonnet 5). Unknown
/// *future* generations (version 5+ in any family) optimistically default to
/// the full ladder: the Anthropic runtime self-heals by stripping the
/// reasoning fields and retrying if a model rejects them, so optimism degrades
/// gracefully while pessimism silently disables effort until someone probes
/// the model and updates a table.
pub fn anthropic_reasoning_caps(model: &str) -> AnthropicReasoningCaps {
    let base = normalized_claude_caps_key(model);
    if !base.starts_with("claude") {
        return AnthropicReasoningCaps::NONE;
    }
    if base.contains("mythos") {
        return AnthropicReasoningCaps::EFFORT_NO_XHIGH;
    }
    let (family, version) = parse_claude_family_version(&base);
    let Some(version) = version else {
        return AnthropicReasoningCaps::NONE;
    };
    match family {
        Some("opus") => {
            if version >= (4, 7) {
                AnthropicReasoningCaps::FULL
            } else if version == (4, 6) {
                AnthropicReasoningCaps::EFFORT_NO_XHIGH
            } else if version == (4, 5) {
                AnthropicReasoningCaps::MANUAL_WITH_EFFORT
            } else {
                AnthropicReasoningCaps::NONE
            }
        }
        Some("sonnet") => {
            if version >= (5, 0) {
                AnthropicReasoningCaps::FULL
            } else if version == (4, 6) {
                AnthropicReasoningCaps::EFFORT_NO_XHIGH
            } else if version == (3, 7) {
                AnthropicReasoningCaps::MANUAL_ONLY
            } else {
                AnthropicReasoningCaps::NONE
            }
        }
        // Optimistic default for new generations (Fable 5, Haiku 5, future
        // families): assume the modern full ladder from version 5 on.
        _ => {
            if version >= (5, 0) {
                AnthropicReasoningCaps::FULL
            } else {
                AnthropicReasoningCaps::NONE
            }
        }
    }
}

pub fn anthropic_map_tool_name_for_oauth(name: &str) -> String {
    match name {
        "bash" => "Bash",
        "read" => "Read",
        "write" => "Write",
        "edit" => "Edit",
        "glob" => "Glob",
        "grep" => "Grep",
        "task" => "Agent",
        "schedule" => "ScheduleWakeup",
        "manage_skill" => "Skill",
        _ => name,
    }
    .to_string()
}

pub fn anthropic_map_tool_name_from_oauth(name: &str) -> String {
    match name {
        "Bash" => "bash",
        "Read" => "read",
        "Write" => "write",
        "Edit" => "edit",
        "Glob" => "glob",
        "Grep" => "grep",
        "Agent" => "task",
        "ScheduleWakeup" => "schedule",
        "Skill" => "manage_skill",
        _ => name,
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_claude_code_short_name_is_the_newest_model_of_its_family() {
        let offered = |models: &[&str]| models.iter().map(|model| model.to_string()).collect::<Vec<_>>();
        let models = offered(&[
            "gpt-5.5",
            "anthropic/claude-sonnet-4.6",
            "anthropic/claude-sonnet-5",
            "anthropic/claude-3.7-sonnet",
            "us.anthropic.claude-haiku-4-5-20251001-v1:0",
            "anthropic/claude-opus-4-20250514",
            "anthropic/claude-opus-4.8",
        ]);
        let named = |name: &str| super::newest_claude_for(name, &models);
        assert_eq!(named("sonnet"), Some("anthropic/claude-sonnet-5"));
        assert_eq!(named("Opus[1m]"), Some("anthropic/claude-opus-4.8"));
        assert_eq!(named("haiku"), Some("us.anthropic.claude-haiku-4-5-20251001-v1:0"));
        assert_eq!(named("fable"), None);
        assert_eq!(super::claude_short_name("claude-sonnet-5"), None);
        assert_eq!(super::newest_claude("sonnet", &offered(&["my-sonnet"])), None);
        assert_eq!(
            super::newest_claude("Sonnet", &offered(&["anthropic/claude-sonnet-4.6"])),
            Some("anthropic/claude-sonnet-4.6")
        );

        // Bedrock/revision suffixes must not impersonate minor versions.
        let bedrock = offered(&[
            "us.anthropic.claude-sonnet-4-20250514-v1:8",
            "anthropic/claude-sonnet-4-20250514-009",
            "anthropic/claude-sonnet-4.6",
        ]);
        assert_eq!(
            super::newest_claude_for("sonnet", &bedrock),
            Some("anthropic/claude-sonnet-4.6")
        );

        // Alphabetically sorted dated snapshots pick the newest date; floating/latest wins ties.
        let dated = offered(&["claude-3-5-sonnet-20240620", "claude-3-5-sonnet-20241022"]);
        assert_eq!(
            super::newest_claude_for("sonnet", &dated),
            Some("claude-3-5-sonnet-20241022")
        );
        let latest = offered(&["claude-3-7-sonnet-20250219", "claude-3-7-sonnet-latest"]);
        assert_eq!(
            super::newest_claude_for("sonnet", &latest),
            Some("claude-3-7-sonnet-latest")
        );

        // `[1m]` preference matches the request regardless of catalog order.
        let with_1m = offered(&["anthropic/claude-sonnet-4.6[1m]", "anthropic/claude-sonnet-4.6"]);
        assert_eq!(
            super::newest_claude_for("sonnet", &with_1m),
            Some("anthropic/claude-sonnet-4.6")
        );
        assert_eq!(
            super::newest_claude_for("sonnet[1m]", &with_1m),
            Some("anthropic/claude-sonnet-4.6[1m]")
        );

        // A provider namespace containing "claude" does not distort version parsing.
        let prefixed = offered(&[
            "claude-proxy-9/anthropic/claude-sonnet-4-5",
            "anthropic/claude-sonnet-4-6",
        ]);
        assert_eq!(
            super::newest_claude_for("sonnet", &prefixed),
            Some("anthropic/claude-sonnet-4-6")
        );
    }

    #[test]
    fn oauth_tool_name_mapping_is_reversible_for_known_tools() {
        for (local, oauth) in [
            ("bash", "Bash"),
            ("read", "Read"),
            ("task", "Agent"),
            ("schedule", "ScheduleWakeup"),
            ("manage_skill", "Skill"),
        ] {
            assert_eq!(anthropic_map_tool_name_for_oauth(local), oauth);
            assert_eq!(anthropic_map_tool_name_from_oauth(oauth), local);
        }
        assert_eq!(anthropic_map_tool_name_for_oauth("custom"), "custom");
    }
}
