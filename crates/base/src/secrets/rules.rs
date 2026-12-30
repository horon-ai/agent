use regex::Regex;
use std::sync::OnceLock;

/// Whole-match token shapes, paired with the label their placeholders carry.
pub(crate) const DIRECT: &[(&str, &str)] = &[
    ("anthropic", r"sk-ant-(?:api\d{2}|(?:oat|ort)01)-[A-Za-z0-9_-]{20,}"),
    ("openrouter", r"sk-or-v1-[A-Za-z0-9_-]{20,}"),
    // The plain form has no hyphens, or names such as `sk-loading-…` would match.
    (
        "openai",
        r"(?-u:\b)sk-(?:(?:proj|svcacct|admin)-[A-Za-z0-9_-]{20,}|[A-Za-z0-9]{32,})",
    ),
    ("github", r"gh[pousr]_[A-Za-z0-9]{20,}"),
    ("github_pat", r"github_pat_[A-Za-z0-9_]{20,}"),
    ("google_oauth", r"ya29\.[A-Za-z0-9._-]{20,}"),
    ("google_api", r"AIza[0-9A-Za-z_-]{20,}"),
    ("gitlab", r"(?-u:\b)glpat-[A-Za-z0-9_-]{20,}"),
    ("npm", r"(?-u:\b)npm_[A-Za-z0-9]{36}(?-u:\b)"),
    ("huggingface", r"(?-u:\b)hf_[A-Za-z0-9]{30,}"),
    ("stripe", r"(?-u:\b)(?:[sr]k_live|whsec)_[A-Za-z0-9]{20,}"),
    (
        "slack",
        r"xox[abeprs]-[A-Za-z0-9.-]{10,}|(?-u:\b)xapp-[A-Za-z0-9-]{20,}",
    ),
    ("aws", r"(?-u:\b)A(?:KI|SI)A[0-9A-Z]{16}(?-u:\b)"),
    ("bearer", r"(?i)Bearer\s+[A-Za-z0-9._~+/=-]{20,}"),
    ("jwt", r"eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}"),
    (
        "private_key",
        r"(?s)-----BEGIN (?:[A-Z]+ )?PRIVATE KEY-----.*?-----END (?:[A-Z]+ )?PRIVATE KEY-----",
    ),
];

/// `KEY=VALUE` shapes: group 1 is the key prefix, group 2 the credential.
pub(crate) const ASSIGNMENT: &[&str] = &[
    // The password in an address; one that a variable fills in is none.
    r#"([A-Za-z][A-Za-z0-9+.-]*://[^\s:/?#@'"`\[\]]*:)([^\s/?#@'"`\[\]$<{%*][^\s/?#@'"`\[\]]*)@"#,
    r"(?m)^\s*(OPENROUTER_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(CONIFER_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(OPENCODE_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(OPENCODE_GO_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(ZHIPU_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(ZAI_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(302AI_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(BASETEN_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(CORTECS_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(DEEPSEEK_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(FIRMWARE_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(HF_TOKEN\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(MOONSHOT_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(NEBIUS_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(SCALEWAY_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(STACKIT_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(GROQ_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(MISTRAL_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(PERPLEXITY_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(TOGETHER_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(DEEPINFRA_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(XAI_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(LMSTUDIO_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(OLLAMA_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(CHUTES_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(CEREBRAS_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(BELVEDIR_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(OPENAI_COMPAT_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(ANTHROPIC_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(OPENAI_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(AZURE_OPENAI_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(CURSOR_API_KEY\s*=\s*)([^\r\n]+)",
    r"(?m)^\s*(GITHUB_TOKEN\s*=\s*)([^\r\n]+)",
    r"(?im)^\s*((?:export\s+)?(?:[A-Z][A-Z0-9_]*)?(?:API_KEY|TOKEN|SECRET|PASSWORD|COOKIE)\s*=\s*)([^\r\n]+)",
    r"(?im)^\s*(AUTHORIZATION\s*[:=]\s*)([^\r\n]+)",
    r#"(?i)(?:^|[^A-Za-z0-9_])((?:[A-Za-z0-9_-]*[-_])?(?:api[-_]?key|token|secret|password|passwd|cookie)\s*=\s*")([^"\r\n]+)""#,
    r#"(?i)(?:^|[^A-Za-z0-9_])((?:[A-Za-z0-9_-]*[-_])?(?:api[-_]?key|token|secret|password|passwd|cookie)\s*=\s*')([^'\r\n]+)'"#,
    r#"(?i)(?:^|[^A-Za-z0-9_])((?:[A-Za-z0-9_-]*[-_])?(?:api[-_]?key|token|secret|password|passwd|cookie)\s*=\s*)([^\s"'`,;)&#}>\r\n]+)"#,
    r#"(?i)("[A-Za-z0-9_.-]*(?:api_?key|api-?key|token|secret|password|passwd|authorization|cookie)"\s*:\s*")((?:[^"\r\n\\]|\\.)+)""#,
    r#"(?i)(\\"[A-Za-z0-9_.-]*(?:api_?key|api-?key|token|secret|password|passwd|authorization|cookie)\\"\s*:\s*\\")((?:[^"\\\r\n]|\\[^"])+)\\""#,
];

/// Key names [`ASSIGNMENT`] already covers, so a runtime key name is not
/// compiled twice.
pub(crate) const STATIC_ASSIGNMENT_KEYS: &[&str] = &[
    "OPENROUTER_API_KEY",
    "CONIFER_API_KEY",
    "OPENCODE_API_KEY",
    "OPENCODE_GO_API_KEY",
    "ZHIPU_API_KEY",
    "ZAI_API_KEY",
    "302AI_API_KEY",
    "BASETEN_API_KEY",
    "CORTECS_API_KEY",
    "DEEPSEEK_API_KEY",
    "FIRMWARE_API_KEY",
    "HF_TOKEN",
    "MOONSHOT_API_KEY",
    "NEBIUS_API_KEY",
    "SCALEWAY_API_KEY",
    "STACKIT_API_KEY",
    "GROQ_API_KEY",
    "MISTRAL_API_KEY",
    "PERPLEXITY_API_KEY",
    "TOGETHER_API_KEY",
    "DEEPINFRA_API_KEY",
    "XAI_API_KEY",
    "LMSTUDIO_API_KEY",
    "OLLAMA_API_KEY",
    "CHUTES_API_KEY",
    "CEREBRAS_API_KEY",
    "BELVEDIR_API_KEY",
    "OPENAI_COMPAT_API_KEY",
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "AZURE_OPENAI_API_KEY",
    "CURSOR_API_KEY",
    "GITHUB_TOKEN",
];

pub(crate) fn direct_regexes() -> &'static [(&'static str, Regex)] {
    static COMPILED: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    COMPILED.get_or_init(|| {
        DIRECT
            .iter()
            .filter_map(|(label, pattern)| match Regex::new(pattern) {
                Ok(regex) => Some((*label, regex)),
                Err(_) => None,
            })
            .collect()
    })
}

pub(crate) fn assignment_regexes() -> &'static [Regex] {
    static COMPILED: OnceLock<Vec<Regex>> = OnceLock::new();
    COMPILED.get_or_init(|| {
        let mut out = Vec::with_capacity(ASSIGNMENT.len());
        for pattern in ASSIGNMENT {
            if let Ok(regex) = Regex::new(pattern) {
                out.push(regex);
            }
        }
        out
    })
}

/// Assignment shapes for the API key names configured at runtime.
pub(crate) fn custom_assignment_regexes() -> Vec<(String, Regex)> {
    let mut compiled = Vec::new();
    let mut seen: std::collections::HashSet<String> =
        STATIC_ASSIGNMENT_KEYS.iter().map(|key| (*key).to_string()).collect();
    for source in [
        "HORON_AGENT_OPENROUTER_API_KEY_NAME",
        "HORON_AGENT_OPENAI_COMPAT_API_KEY_NAME",
    ] {
        let key_name = match std::env::var(source) {
            Ok(value) => {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    continue;
                }
                trimmed.to_string()
            }
            Err(_) => continue,
        };
        if !key_name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        {
            crate::logging::warn(&format!("ignoring invalid custom secret key name from {source}"));
            continue;
        }
        if !seen.insert(key_name.clone()) {
            continue;
        }
        let pattern = format!(r"(?m)^\s*({}\s*=\s*)([^\r\n]+)", regex::escape(&key_name));
        if let Ok(regex) = Regex::new(&pattern) {
            crate::logging::debug(&format!("adding custom secret pattern for key={key_name}"));
            compiled.push((key_name, regex));
        }
    }
    compiled
}
