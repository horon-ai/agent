//! Recognizing a schema rejection in a provider's error text.
//!
//! The allow-list in [`crate::registry`] shrinks the blast radius of an unknown
//! construct, but it cannot be complete: a provider may reject something horon-agent
//! believed was fine. When that happens the failure is currently a hard 400 the
//! user reports as a GitHub issue days later. Parsing the error instead lets the
//! same turn recover, and lets horon-agent report exactly which keyword to add.
//!
//! The three shapes below are verbatim from the filed issues, so the parser is
//! tested against real provider output rather than invented strings.

use serde_json::Value;

/// What a provider objected to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaRejection {
    /// Every offending JSON Schema keyword the provider named.
    ///
    /// Plural because a real Gemini 400 reports a `fieldViolations` array and
    /// names each bad keyword separately. Learning only the first would cost
    /// one failed turn per bad keyword, so a schema with three of them would
    /// look like the recovery layer was broken. Observed live: a single
    /// response naming both `dependentRequired` and `unevaluatedItems`.
    pub keywords: Vec<String>,
    /// The offending `format` value, when the provider names one.
    pub format: Option<String>,
    /// The tool whose schema was rejected, when the provider names one.
    pub tool: Option<String>,
}

impl SchemaRejection {
    /// The first named keyword, for callers that only need one.
    pub fn keyword(&self) -> Option<&str> {
        self.keywords.first().map(String::as_str)
    }

    /// Whether this rejection identifies something actionable to strip. A
    /// rejection we cannot attribute is not worth retrying: the retry would
    /// send a byte-identical request.
    pub fn is_actionable(&self) -> bool {
        !self.keywords.is_empty() || self.format.is_some()
    }
}

/// Extract a schema rejection from a provider error message.
///
/// Returns `None` for errors that are not about tool schemas, so callers can
/// use this as the retry predicate directly.
pub fn classify(message: &str) -> Option<SchemaRejection> {
    let tool = extract_tool(message);

    // Gemini / Antigravity (#754):
    //   Invalid JSON payload received. Unknown name "propertyNames" at
    //   'request.tools[0].function_declarations[32].parameters.properties[0].value':
    //   Cannot find field.
    if message.contains("Cannot find field") {
        let names = extract_all_quoted_after(message, "Unknown name");
        if !names.is_empty() {
            return Some(SchemaRejection {
                keywords: names,
                format: None,
                tool,
            });
        }
    }

    // OpenAI (#543): 'uri' is not a valid format.
    if let Some(format) = extract_quoted_before(message, "is not a valid format") {
        return Some(SchemaRejection {
            keywords: Vec::new(),
            format: Some(format),
            tool,
        });
    }

    // OpenAI (#687): 'uniqueItems' is not permitted.
    if let Some(keyword) = extract_quoted_before(message, "is not permitted") {
        return Some(SchemaRejection {
            keywords: vec![keyword],
            format: None,
            tool,
        });
    }

    // Gemini (#655): required fields ['label'] are not defined in the schema
    // properties. Structural, not a keyword, but still a schema rejection the
    // caller can act on by re-normalizing with pruning enabled.
    if message.contains("are not defined in the schema properties") {
        return Some(SchemaRejection {
            keywords: vec!["required".to_string()],
            format: None,
            tool,
        });
    }

    // OpenAI (#713): "schema must have a 'type' key". Structural: nothing can be
    // stripped to fix it, so it is reported as a recognized-but-unactionable
    // schema error. That labels the failure for the user instead of surfacing a
    // raw 400, and keeps the caller from retrying a byte-identical request.
    // Prevention already handles this by declining strict mode, so a rejection
    // reaching here means a schema horon-agent did not expect.
    if message.contains("must have a 'type' key") || message.contains("is not of type") {
        return Some(SchemaRejection {
            keywords: Vec::new(),
            format: None,
            tool,
        });
    }

    // Anthropic / OpenRouter (#495) and the Antigravity Claude bridge.
    if message.contains("does not support oneOf, allOf, or anyOf")
        || (message.contains("input_schema") && message.contains("JSON Schema draft 2020-12"))
    {
        return Some(SchemaRejection {
            keywords: vec!["anyOf".to_string()],
            format: None,
            tool,
        });
    }

    None
}

/// Whether an error is *about* tool schemas at all, even if unattributable.
/// Used to label a hard failure with a useful hint instead of a raw 400.
pub fn is_schema_error(message: &str) -> bool {
    if classify(message).is_some() {
        return true;
    }
    let lowered = message.to_ascii_lowercase();
    lowered.contains("invalid_function_parameters")
        || lowered.contains("invalid schema for function")
        || (lowered.contains("function_declarations") && lowered.contains("invalid"))
}

fn extract_tool(message: &str) -> Option<String> {
    // OpenAI: Invalid schema for function 'mcp__firecrawl__firecrawl_map': ...
    extract_quoted_after(message, "for function")
}

/// Trim the quoting artifacts left by a provider that embedded a JSON document
/// inside its own error string, which is how the real Antigravity 400 arrives
/// (`Unknown name \"propertyNames\"`).
fn clean_token(token: &str) -> Option<String> {
    let token = token.trim().trim_matches('\\').trim();
    (!token.is_empty()).then(|| token.to_string())
}

/// The first single- or double-quoted token appearing after `marker`.
fn extract_quoted_after(message: &str, marker: &str) -> Option<String> {
    let start = message.find(marker)? + marker.len();
    let rest = &message[start..];
    let quote = rest.find(['\'', '"'])?;
    let quote_char = rest[quote..].chars().next()?;
    let after = &rest[quote + quote_char.len_utf8()..];
    let end = after.find(quote_char)?;
    clean_token(&after[..end])
}

/// Every distinct quoted token following any occurrence of `marker`.
///
/// A Gemini 400 repeats "Unknown name X" once per `fieldViolations` entry, and
/// the top-level `message` duplicates the first one, so this both collects all
/// of them and deduplicates.
fn extract_all_quoted_after(message: &str, marker: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut cursor = 0usize;
    while let Some(offset) = message[cursor..].find(marker) {
        let start = cursor + offset;
        if let Some(token) = extract_quoted_after(&message[start..], marker)
            && !found.contains(&token)
        {
            found.push(token);
        }
        cursor = start + marker.len();
    }
    found
}

/// The last single- or double-quoted token appearing before `marker`.
fn extract_quoted_before(message: &str, marker: &str) -> Option<String> {
    let end = message.find(marker)?;
    let head = message[..end].trim_end();
    let close = head.rfind(['\'', '"'])?;
    let quote_char = head[close..].chars().next()?;
    let open = head[..close].rfind(quote_char)?;
    clean_token(&head[open + quote_char.len_utf8()..close])
}

/// Whether a schema still contains the construct a provider rejected. Used to
/// avoid a pointless retry when the rejection names something horon-agent did not
/// send (which would otherwise loop).
pub fn schema_contains_keyword(schema: &Value, keyword: &str) -> bool {
    match schema {
        Value::Object(map) => map
            .iter()
            .any(|(key, value)| key == keyword || schema_contains_keyword(value, keyword)),
        Value::Array(items) => items.iter().any(|i| schema_contains_keyword(i, keyword)),
        _ => false,
    }
}
