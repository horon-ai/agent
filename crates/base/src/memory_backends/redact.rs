//! Shared secret redaction for all pluggable memory backends.
//!
//! Applied before writing queues, SQLite rows, markdown files, outbox items,
//! or consolidated summaries, matching `oh-my-pi`'s `memory-backend/redact.ts`
//! and chaining Horon's own `crate::message::redact_secrets`.

use regex::Regex;
use std::sync::LazyLock;

fn compile_regex(pattern: &str) -> Option<Regex> {
    match Regex::new(pattern) {
        Ok(re) => Some(re),
        Err(err) => {
            crate::logging::warn(&format!("memory_backends::redact: invalid regex `{pattern}`: {err}"));
            None
        }
    }
}

static AWS_KEY_RE: LazyLock<Option<Regex>> = LazyLock::new(|| compile_regex(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b"));
static GITHUB_TOKEN_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile_regex(r"\b(?:(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{22,})\b"));
static NPM_TOKEN_RE: LazyLock<Option<Regex>> = LazyLock::new(|| compile_regex(r"\bnpm_[A-Za-z0-9]{36}\b"));
static SLACK_TOKEN_RE: LazyLock<Option<Regex>> = LazyLock::new(|| compile_regex(r"\bxox[baprs]-[A-Za-z0-9-]{10,}\b"));
static GOOGLE_KEY_RE: LazyLock<Option<Regex>> = LazyLock::new(|| compile_regex(r"\bAIza[0-9A-Za-z_-]{35}\b"));
static SK_KEY_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile_regex(r"\bsk-(?:proj-|ant-)?[A-Za-z0-9_-]{20,}\b"));
static JWT_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile_regex(r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b"));
static KEYWORD_SECRET_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile_regex(
        r#"(?i)(\b(?:password|passwd|secret|token|api_?key|access_?key|private_?key|auth_?token|bearer|tok|sk|pk|rk)\b\s*(?:[:=]|\s+is\s+)\s*["']?)([^\s"',;]{12,})(["']?)"#,
    )
});

fn looks_like_secret_value(val: &str) -> bool {
    if val == "[REDACTED]" || val.starts_with("[REDACTED") {
        return false;
    }
    let has_alpha = val.chars().any(|c| c.is_ascii_alphabetic());
    let has_digit = val.chars().any(|c| c.is_ascii_digit());
    (has_alpha && has_digit && val.len() >= 12) || (has_alpha && val.len() >= 16)
}

/// Redact credentials, tokens, JWTs, and keyword-assigned secrets from memory text.
pub fn redact_memory_secrets(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut out = crate::message::redact_secrets(text);
    for re in [
        AWS_KEY_RE.as_ref(),
        GITHUB_TOKEN_RE.as_ref(),
        NPM_TOKEN_RE.as_ref(),
        SLACK_TOKEN_RE.as_ref(),
        GOOGLE_KEY_RE.as_ref(),
        SK_KEY_RE.as_ref(),
        JWT_RE.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        out = re.replace_all(&out, "[REDACTED]").into_owned();
    }
    if let Some(re) = KEYWORD_SECRET_RE.as_ref() {
        out = re
            .replace_all(&out, |caps: &regex::Captures<'_>| {
                let value = &caps[2];
                if looks_like_secret_value(value) {
                    format!("{}[REDACTED]{}", &caps[1], &caps[3])
                } else {
                    caps[0].to_string()
                }
            })
            .into_owned();
    }
    out
}

/// Strip injected memory protocol blocks so auto-retain and embeddings never echo
/// `<memories>`, `<mental_models>`, or `# Memory Guidance` back into storage.
pub fn strip_memory_protocol_tags(text: &str) -> String {
    static BLOCK_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
        compile_regex(
            r"(?s)<(?:memories|mental_models|memory-recall-changes|memory_recall_changes)[^>]*>.*?</(?:memories|mental_models|memory-recall-changes|memory_recall_changes)>",
        )
    });
    match BLOCK_RE.as_ref() {
        Some(re) => re.replace_all(text, "").trim().to_string(),
        None => text.trim().to_string(),
    }
}

/// `text` of a stored memory with the tags that frame a memory block written as
/// plain text, so an entry cannot end the block it is quoted in.
pub fn quote_memory_protocol_tags(text: &str) -> std::borrow::Cow<'_, str> {
    static TAG_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
        compile_regex(r"(?i)<(/?(?:system-reminder|memories|mental_models|memory[-_]recall[-_]changes)\b)")
    });
    match TAG_RE.as_ref() {
        Some(re) => re.replace_all(text, "&lt;$1"),
        None => text.into(),
    }
}

/// Strip fenced code blocks when building compact conversational context snippets.
pub fn strip_fenced_code_blocks(text: &str) -> String {
    static FENCE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| compile_regex(r"(?s)```[^\n]*\n.*?```"));
    match FENCE_RE.as_ref() {
        Some(re) => re.replace_all(text, "[code block omitted]").into_owned(),
        None => text.to_string(),
    }
}
