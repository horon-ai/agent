//! Opt-in mid-stream rules.
//!
//! An operator can declare `[[stream_rules]]` entries, each with an `id`, a
//! `pattern` (Rust `regex`) and a `body`. While a response streams, the
//! assistant's own text is matched against those patterns. A match aborts the
//! response before any of it reaches the conversation, injects the rule body as
//! a system reminder, and re-issues the request from the same conversation
//! state, so the model sees the rule it broke instead of shipping the text.
//!
//! Four properties are deliberate:
//!
//! * The matcher is never constructed when `[features] stream_rules` is off, so
//!   a default install pays nothing per token and behaves exactly as before.
//! * A rule that already matched in this turn is never retried, so a model that
//!   keeps repeating one phrase cannot spend the whole injection budget on it.
//! * Only assistant text is scanned. Tool arguments arrive as separate stream
//!   events and are never handed to a rule.
//! * The scan is bounded: each delta is matched against the last
//!   [`LOOKBACK_BYTES`] of text plus one preceding character, which is enough
//!   for a phrase split across two chunks while keeping a long response from
//!   costing a full re-scan per token.

use super::*;
use crate::terminal_println as println;
use serde_json::Value;
use std::collections::BTreeMap;

/// Bytes of already-streamed assistant text one rule may see.
///
/// A pattern longer than this cannot match. That is the documented limit of the
/// rolling buffer, and it keeps the per-delta cost constant.
pub(super) const LOOKBACK_BYTES: usize = 4 * 1024;

/// Rule injections allowed in one turn.
///
/// The fourth distinct rule to match stops the turn instead of retrying, so a
/// provider that keeps producing banned text cannot hold the turn open forever.
pub(super) const MAX_INJECTIONS: u32 = 3;

/// Injection point reported for a mid-stream rule reminder.
///
/// The soft-interrupt points A-D describe user and system queues; a rule abort
/// is its own point, so a client can tell the two apart without inspecting the
/// content.
pub(super) const STREAM_RULE_POINT: &str = "S";

struct StreamRule {
    id: String,
    pattern: regex::Regex,
    body: String,
    /// The pattern watches assistant text.
    text: bool,
    /// The pattern watches every tool call.
    tool_any: bool,
    /// The pattern watches these tool names, lowercased.
    tool_names: HashSet<String>,
    /// Globs on a tool call's `file_path`/`path` argument; empty matches any.
    paths: Vec<crate::globs::Globs>,
    delivery: crate::config::StreamRuleDelivery,
    repeat: crate::config::StreamRuleRepeat,
}

impl StreamRule {
    fn matches_text(&self, window: &str) -> bool {
        self.text && self.pattern.is_match(window)
    }

    fn compile(entry: &crate::config::StreamRuleConfig) -> anyhow::Result<Self> {
        let id = entry.id.trim();
        let pattern = entry.pattern.trim();
        if id.is_empty() || pattern.is_empty() {
            anyhow::bail!("the id and pattern must both be nonempty");
        }
        let pattern =
            regex::Regex::new(pattern).map_err(|error| anyhow::anyhow!("the pattern does not compile ({error})"))?;
        let (mut text, mut tool_any, mut tool_names) = (entry.scope.is_empty(), false, HashSet::new());
        for scope in &entry.scope {
            let scope = scope.trim();
            if scope.is_empty() || scope.eq_ignore_ascii_case("text") {
                text = true;
            } else if scope.eq_ignore_ascii_case("tool") {
                tool_any = true;
            } else if let Some(name) = scope.strip_prefix("tool:").or_else(|| scope.strip_prefix("tool.")) {
                let name = name.trim();
                if !name.is_empty() {
                    tool_names.insert(name.to_ascii_lowercase());
                }
            } else {
                anyhow::bail!("unknown scope '{scope}' (use text, tool, or tool:<name>)");
            }
        }
        let paths = entry
            .paths
            .iter()
            .map(|path| {
                crate::globs::Globs::new(path)
                    .map_err(|error| anyhow::anyhow!("the path glob '{path}' does not compile ({error})"))
            })
            .collect::<anyhow::Result<_>>()?;
        Ok(Self {
            id: id.to_owned(),
            pattern,
            body: entry.body.clone(),
            text,
            tool_any,
            tool_names,
            paths,
            delivery: entry.delivery,
            repeat: entry.repeat,
        })
    }

    fn watches_tool(&self, tool: &str) -> bool {
        if self.tool_any {
            return true;
        }
        if self.tool_names.is_empty() {
            return false;
        }
        if tool.bytes().all(|byte| !byte.is_ascii_uppercase()) {
            return self.tool_names.contains(tool);
        }
        let lowered = tool.to_ascii_lowercase();
        self.tool_names.contains(lowered.as_str())
    }

    fn tracks_repeat(&self) -> bool {
        self.repeat != crate::config::StreamRuleRepeat::Turn
    }
}

/// Validate configured rules and report text matches for an isolated sample.
/// The preview has no session ledger and never emits rule bodies or actions.
pub fn preview_stream_rules(
    entries: &[crate::config::StreamRuleConfig],
    sample: Option<&str>,
) -> anyhow::Result<Vec<(String, crate::config::StreamRuleDelivery)>> {
    use anyhow::Context;

    let window = sample.map(lookback_window);
    let mut ids = HashSet::new();
    let mut matches = Vec::new();
    for entry in entries {
        let rule = StreamRule::compile(entry).with_context(|| format!("stream rule {:?}", entry.id))?;
        if !ids.insert(entry.id.trim()) {
            anyhow::bail!("duplicate stream rule ID {:?}", entry.id);
        }
        if window.is_some_and(|window| rule.matches_text(window)) {
            matches.push((rule.id, rule.delivery));
        }
    }
    Ok(matches)
}

/// One rule that matched, with the body the caller injects.
pub(super) struct StreamRuleHit {
    pub(super) id: String,
    pub(super) body: String,
}

/// What the turn loop should do about a text match.
pub(super) enum StreamRuleAction {
    /// Inject this rule and re-issue the request.
    Retry(StreamRuleHit),
    /// The per-turn injection cap is spent. End the turn naming this rule.
    Capped(StreamRuleHit),
}

/// What the turn loop should do about a tool-call match.
pub(super) enum ToolRuleAction {
    /// Refuse the call before it reaches a tool.
    Block(StreamRuleHit),
    /// Run the call and carry the rule body in its result.
    Passive(StreamRuleHit),
}

/// Per-turn rule state: the compiled rules, the ids already injected, and the
/// number of injections spent.
///
/// It lives for one turn, across every retry of that turn, which is what makes
/// "never retry a rule that already matched" and the three-injection cap hold
/// over repeated attempts.
pub(super) struct TurnStreamRules {
    rules: Vec<StreamRule>,
    matched: HashSet<String>,
    injections: u32,
    /// User-turn index this state was built for, used by repeat policies.
    current_turn: u32,
    /// Rules that fired this turn and whose repeat policy needs the ledger.
    fired: Vec<(String, u32)>,
}

impl TurnStreamRules {
    /// Build the turn's rules from the loaded config.
    ///
    /// With the feature off nothing is compiled: an operator who has not opted
    /// in gets an empty set whose checks return immediately. Rules whose repeat
    /// policy suppresses them this turn are skipped before compilation, so a
    /// session that has already spent a `once` rule pays nothing for it.
    pub(super) fn from_config(ledger: &BTreeMap<String, u32>, current_turn: u32) -> Self {
        let config = crate::config::config();
        if !config.features.stream_rules {
            return Self::empty(current_turn);
        }
        let state = Self::from_entries_with_ledger(&config.stream_rules, ledger, current_turn);
        logging::info(&format!(
            "Mid-stream rules enabled: {} of {} configured rule(s) are enforceable",
            state.rule_count(),
            config.stream_rules.len()
        ));
        state
    }

    fn empty(current_turn: u32) -> Self {
        Self {
            rules: Vec::new(),
            matched: HashSet::new(),
            injections: 0,
            current_turn,
            fired: Vec::new(),
        }
    }

    /// Compile the entries, dropping any that cannot be enforced and any whose
    /// repeat policy suppresses them on `current_turn`.
    ///
    /// An entry with an empty id or pattern, an unparsable pattern or glob, an
    /// unknown scope, or an id already taken is skipped with a warning rather
    /// than failing the turn: a typo in one rule must not disable the rest or
    /// break the session. Duplicate ids are dropped because the transcript
    /// records rules by id.
    pub(super) fn from_entries_with_ledger(
        entries: &[crate::config::StreamRuleConfig],
        ledger: &BTreeMap<String, u32>,
        current_turn: u32,
    ) -> Self {
        let mut rules: Vec<StreamRule> = Vec::with_capacity(entries.len());
        for entry in entries {
            let id = entry.id.trim();
            let pattern = entry.pattern.trim();
            if id.is_empty() || pattern.is_empty() {
                logging::warn("Ignoring a stream rule with an empty id or pattern");
                continue;
            }
            if rules.iter().any(|rule| rule.id == id) {
                logging::warn(&format!("Ignoring a stream rule with the duplicate id '{id}'"));
                continue;
            }
            if suppressed_by_repeat(entry, ledger, current_turn) {
                logging::debug(&format!("Stream rule '{id}' is suppressed by its repeat policy"));
                continue;
            }
            match StreamRule::compile(entry) {
                Ok(rule) => rules.push(rule),
                Err(error) => logging::warn(&format!("Ignoring stream rule '{id}': {error}")),
            }
        }
        Self {
            rules,
            matched: HashSet::new(),
            injections: 0,
            current_turn,
            fired: Vec::new(),
        }
    }

    /// Number of rules that survived compilation.
    pub(super) fn rule_count(&self) -> usize {
        self.rules.len()
    }

    /// Injections spent in this turn.
    pub(super) fn injections(&self) -> u32 {
        self.injections
    }

    /// Match the rolling window of `text` against every interrupt-delivery text
    /// rule that has not matched yet, in config order.
    ///
    /// The first hit decides the action, so two rules matching in the same chunk
    /// are resolved deterministically: the earlier entry wins and the later one
    /// is still available on the next attempt.
    pub(super) fn check(&mut self, text: &str) -> Option<StreamRuleAction> {
        if self.rules.is_empty() {
            return None;
        }
        let mut window: Option<&str> = None;
        let hit = self.rules.iter().find(|rule| {
            if !rule.text
                || rule.delivery != crate::config::StreamRuleDelivery::Interrupt
                || self.matched.contains(&rule.id)
            {
                return false;
            }
            let window = *window.get_or_insert_with(|| lookback_window(text));
            rule.pattern.is_match(window)
        })?;
        let hit = StreamRuleHit {
            id: hit.id.clone(),
            body: hit.body.clone(),
        };
        Some(if self.injections >= MAX_INJECTIONS {
            StreamRuleAction::Capped(hit)
        } else {
            StreamRuleAction::Retry(hit)
        })
    }

    /// Collect every passive text rule that matches the completed response.
    ///
    /// Passive rules never abort: the caller merges these reminders into the
    /// next request instead of re-issuing the one that just finished.
    pub(super) fn passive_text_hits(&mut self, text: &str) -> Vec<StreamRuleHit> {
        if self.rules.is_empty() {
            return Vec::new();
        }
        let window = lookback_window(text);
        let mut hits = Vec::new();
        for rule in &self.rules {
            if rule.delivery == crate::config::StreamRuleDelivery::Passive
                && !self.matched.contains(&rule.id)
                && rule.matches_text(window)
            {
                let hit = StreamRuleHit {
                    id: rule.id.clone(),
                    body: rule.body.clone(),
                };
                Self::record_rule_fired(
                    &mut self.matched,
                    &mut self.fired,
                    &hit.id,
                    rule.tracks_repeat(),
                    self.current_turn,
                );
                hits.push(hit);
            }
        }
        hits
    }

    /// Decide a tool call against the tool-scoped rules.
    ///
    /// The input is matched as compact JSON, and a rule with `paths` only fires
    /// when the call's `file_path`/`path` argument matches one of its globs.
    pub(super) fn check_tool(&mut self, tool: &str, input: &Value) -> Option<ToolRuleAction> {
        if self.rules.is_empty() {
            return None;
        }
        let mut serialized: Option<String> = None;
        let rule = self.rules.iter().find(|rule| {
            if self.matched.contains(&rule.id) || !rule.watches_tool(tool) || !self.tool_path_matches(rule, input) {
                return false;
            }
            let text = serialized.get_or_insert_with(|| serde_json::to_string(input).unwrap_or_default());
            rule.pattern.is_match(text)
        })?;
        let hit = StreamRuleHit {
            id: rule.id.clone(),
            body: rule.body.clone(),
        };
        let delivery = rule.delivery;
        let tracks_repeat = rule.tracks_repeat();
        Self::record_rule_fired(
            &mut self.matched,
            &mut self.fired,
            &hit.id,
            tracks_repeat,
            self.current_turn,
        );
        Some(match delivery {
            crate::config::StreamRuleDelivery::Interrupt => ToolRuleAction::Block(hit),
            crate::config::StreamRuleDelivery::Passive => ToolRuleAction::Passive(hit),
        })
    }

    fn tool_path_matches(&self, rule: &StreamRule, input: &Value) -> bool {
        if rule.paths.is_empty() {
            return true;
        }
        let Some(path) = input
            .get("file_path")
            .or_else(|| input.get("path"))
            .and_then(Value::as_str)
        else {
            return false;
        };
        rule.paths.iter().any(|pattern| pattern.matches(path))
    }

    /// Record that this rule's body was injected, spending one injection.
    pub(super) fn record_injection(&mut self, hit: &StreamRuleHit) {
        self.injections += 1;
        let tracked = self
            .rules
            .iter()
            .find(|rule| rule.id == hit.id)
            .is_some_and(StreamRule::tracks_repeat);
        Self::record_rule_fired(&mut self.matched, &mut self.fired, &hit.id, tracked, self.current_turn);
    }

    /// Mark a rule spent for this turn and remember the ledger write its repeat
    /// policy needs.
    fn record_rule_fired(
        matched: &mut HashSet<String>,
        fired: &mut Vec<(String, u32)>,
        id: &str,
        tracks_repeat: bool,
        current_turn: u32,
    ) {
        matched.insert(id.to_owned());
        if tracks_repeat {
            fired.push((id.to_owned(), current_turn));
        }
    }

    /// Move this turn's repeat-policy fires into the session ledger.
    pub(super) fn flush_ledger(&mut self, ledger: &mut BTreeMap<String, u32>) {
        for (id, turn) in self.fired.drain(..) {
            ledger.insert(id, turn);
        }
    }
}

fn suppressed_by_repeat(
    entry: &crate::config::StreamRuleConfig,
    ledger: &BTreeMap<String, u32>,
    current_turn: u32,
) -> bool {
    let last = ledger.get(entry.id.trim());
    match entry.repeat {
        crate::config::StreamRuleRepeat::Turn => false,
        crate::config::StreamRuleRepeat::Once => last.is_some(),
        crate::config::StreamRuleRepeat::AfterGap => {
            last.is_some_and(|last| current_turn.saturating_sub(*last) < entry.repeat_gap.max(1))
        }
    }
}

/// The current user-turn index for repeat policies: one-based count of user
/// messages carrying text, excluding harness-inserted system reminders.
pub(super) fn user_turn_index(session: &crate::session::Session) -> u32 {
    session
        .active_context()
        .iter()
        .filter(|message| {
            message.role == Role::User
                && message.display_role.is_none()
                && message
                    .content
                    .iter()
                    .any(|block| matches!(block, ContentBlock::Text { .. }))
        })
        .count() as u32
}

/// The assistant text one rule may see: the last [`LOOKBACK_BYTES`] bytes plus
/// one preceding character.
///
/// The extra character is boundary context. A pattern anchored with `\b` or `^`
/// would otherwise see a false boundary wherever the window happens to start,
/// so the window always begins one character before the region it scans.
pub(super) fn lookback_window(text: &str) -> &str {
    if text.len() <= LOOKBACK_BYTES {
        return text;
    }
    let mut start = text.len() - LOOKBACK_BYTES;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    if let Some(boundary) = text[..start].chars().next_back() {
        start -= boundary.len_utf8();
    }
    &text[start..]
}

/// The reminder a matching rule injects.
pub(super) fn reminder(hit: &StreamRuleHit) -> String {
    format!(
        "<system-reminder>Mid-stream rule \"{}\" matched while you were writing. {}</system-reminder>",
        hit.id, hit.body
    )
}

/// The notice written when the injection cap stops the turn.
pub(super) fn cap_notice(hit: &StreamRuleHit) -> String {
    format!(
        "Mid-stream rule \"{}\" matched after {} rule injections this turn; the turn stopped without another retry.",
        hit.id, MAX_INJECTIONS
    )
}

/// The tool result a blocked tool-scoped rule returns instead of running.
pub(super) fn blocked_message(hit: &StreamRuleHit) -> String {
    format!("Blocked by rule \"{}\": {}", hit.id, hit.body)
}

/// The reminder appended to a passively watched tool's result.
pub(super) fn tool_passive_reminder(hit: &StreamRuleHit) -> String {
    format!(
        "\n\n<system-reminder>Rule \"{}\": {}</system-reminder>",
        hit.id, hit.body
    )
}

/// The reminder a passive text rule merges into the next request.
pub(super) fn text_passive_reminder(hit: &StreamRuleHit) -> String {
    format!(
        "<system-reminder>Rule \"{}\" matched: {}</system-reminder>",
        hit.id, hit.body
    )
}

/// Outcome of checking blocking mid-stream text guards (`[[stream_rules]]` and
/// prose repeat guard) on one streamed text delta in `run_turn`.
pub(super) enum BlockingTextGuardOutcome {
    Continue,
    Retry,
    Stop,
}

impl Agent {
    /// Store the notice the injection cap leaves behind.
    ///
    /// It is an assistant-role text message displayed as a system notice, so the
    /// model reads it on the next turn and the user reads it in the transcript,
    /// exactly like the loop-guard and turn-recovery stops.
    pub(super) fn record_stream_rule_stop(&mut self, notice: &str) {
        self.add_message_with_display_role(
            Role::Assistant,
            vec![ContentBlock::Text {
                text: notice.to_string(),
                cache_control: None,
            }],
            Some(StoredDisplayRole::System),
        );
    }

    /// Check interrupt text `[[stream_rules]]` and the prose repeat guard for one
    /// streamed delta in the blocking turn loop (`horon-agent run` / `repl`).
    pub(super) fn check_blocking_text_guards(
        &mut self,
        stream_rule_state: &mut TurnStreamRules,
        prose_guard: &mut Option<super::turn_streaming_mpsc::prose_repeat::ProseRepeatGuard>,
        text_content: &str,
        delta: &str,
        print_output: bool,
    ) -> anyhow::Result<BlockingTextGuardOutcome> {
        if let Some(action) = stream_rule_state.check(text_content) {
            match action {
                StreamRuleAction::Retry(hit) => {
                    logging::warn(&format!(
                        "Mid-stream rule '{}' matched; aborting the response and retrying after injection {}/{}",
                        hit.id,
                        stream_rule_state.injections() + 1,
                        MAX_INJECTIONS
                    ));
                    stream_rule_state.record_injection(&hit);
                    stream_rule_state.flush_ledger(&mut self.session.stream_rule_ledger);
                    let reminder = reminder(&hit);
                    self.add_message_with_display_role(
                        Role::User,
                        vec![ContentBlock::Text {
                            text: reminder,
                            cache_control: None,
                        }],
                        Some(StoredDisplayRole::System),
                    );
                    self.save_session()?;
                    if print_output && !self.is_graceful_shutdown() && text_content.len() > delta.len() {
                        println!();
                    }
                    return Ok(BlockingTextGuardOutcome::Retry);
                }
                StreamRuleAction::Capped(hit) => {
                    logging::warn(&format!(
                        "Mid-stream rule '{}' matched with the injection cap spent; stopping the turn",
                        hit.id
                    ));
                    let notice = cap_notice(&hit);
                    self.record_stream_rule_stop(&notice);
                    self.save_session()?;
                    if print_output && !self.is_graceful_shutdown() {
                        println!("\n{notice}");
                    }
                    return Ok(BlockingTextGuardOutcome::Stop);
                }
            }
        }
        if let Some(sentence) = prose_guard.as_mut().and_then(|guard| guard.feed(delta)) {
            logging::warn("Repeated prose detected; stopping the turn");
            let notice = self.finish_prose_repeat_stop(text_content, &sentence)?;
            if print_output && !self.is_graceful_shutdown() {
                println!("\n{notice}");
            }
            return Ok(BlockingTextGuardOutcome::Stop);
        }
        Ok(BlockingTextGuardOutcome::Continue)
    }

    /// Merge passive text `[[stream_rules]]` hits into the turn reminder slot.
    pub(super) fn apply_passive_text_stream_rules(
        &mut self,
        stream_rule_state: &mut TurnStreamRules,
        text_content: &str,
    ) {
        for hit in stream_rule_state.passive_text_hits(text_content) {
            let reminder = text_passive_reminder(&hit);
            Self::merge_system_reminder(&mut self.current_turn_system_reminder, &reminder);
        }
        stream_rule_state.flush_ledger(&mut self.session.stream_rule_ledger);
    }
}
