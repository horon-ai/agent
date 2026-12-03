//! Per-process rule allow list and the agent-name match.
//!
//! `--rules <patterns>` keeps only matching rules for one launch, the way
//! `--skills` does for skills; `--no-rules` (`HORON_AGENT_NO_RULES=1`) keeps
//! none and wins over it. Every read of the effective rule set goes through
//! [`allows`], so a filtered rule is absent from the prompt, from `rule://`
//! and from the glob attachment alike.

use anyhow::{Result, bail};

/// Comma-separated allow patterns; `*` matches any run of characters.
pub const RULES_ALLOW_ENV: &str = "HORON_AGENT_RULES_ALLOW";

/// Legacy fallback consulted when [`RULES_ALLOW_ENV`] is unset.
const RULES_ALLOW_FALLBACK_ENV: &str = "HORON_AGENT_RULES";

const MAX_PATTERNS: usize = 32;
const MAX_PATTERN_LEN: usize = 64;

/// Whether `--no-rules` (`HORON_AGENT_NO_RULES=1`) disables all rules for this process.
pub(super) fn disabled() -> bool {
    std::env::var(crate::prompt::NO_RULES_ENV).is_ok_and(|value| value == "1")
}

/// Split and check a pattern list, so a bad one fails before the first request.
pub fn parse_patterns(raw: &str) -> Result<Vec<String>> {
    let patterns: Vec<String> = raw
        .split(',')
        .map(str::trim)
        .filter(|pattern| !pattern.is_empty())
        .map(str::to_string)
        .collect();
    if patterns.is_empty() {
        bail!("--rules needs at least one name or pattern");
    }
    if patterns.len() > MAX_PATTERNS {
        bail!(
            "--rules accepts at most {MAX_PATTERNS} patterns, got {}",
            patterns.len()
        );
    }
    for pattern in &patterns {
        if pattern.len() > MAX_PATTERN_LEN {
            bail!("--rules pattern {pattern:?} is longer than {MAX_PATTERN_LEN} bytes");
        }
        if let Some(bad) = pattern
            .chars()
            .find(|ch| !(ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.' | '@' | '*')))
        {
            bail!("--rules pattern {pattern:?} contains {bad:?}; use letters, digits, '-', '_', '.', '@' and '*'");
        }
    }
    Ok(patterns)
}

/// The allow list of this process, or `None` when every rule is allowed.
pub(super) fn allow_list() -> Option<Vec<String>> {
    let raw = std::env::var(RULES_ALLOW_ENV)
        .or_else(|_| std::env::var(RULES_ALLOW_FALLBACK_ENV))
        .ok()?;
    Some(
        raw.split(',')
            .map(str::trim)
            .filter(|pattern| !pattern.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// Whether `name` passes `patterns`. An empty list allows nothing.
pub(super) fn allows(patterns: &[String], name: &str) -> bool {
    patterns.iter().any(|pattern| matches(pattern, name))
}

/// `*` wildcard match, linear in the text with one backtrack point.
pub(super) fn matches(pattern: &str, text: &str) -> bool {
    let (pattern, text) = (pattern.as_bytes(), text.as_bytes());
    let (mut p, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if p < pattern.len() && pattern[p] == b'*' {
            star = Some((p, t));
            p += 1;
        } else if p < pattern.len() && pattern[p] == text[t] {
            p += 1;
            t += 1;
        } else if let Some((star_p, star_t)) = star {
            p = star_p + 1;
            t = star_t + 1;
            star = Some((star_p, star_t + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|byte| *byte == b'*')
}
