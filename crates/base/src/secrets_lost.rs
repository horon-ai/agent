//! Detection of secret placeholders whose real values are no longer in memory.

use super::{PLACEHOLDER_BASE_ALPHABET, is_placeholder, session_vault_with};
use serde_json::Value;

/// Whether any string inside `value` contains a secret placeholder prefix.
pub fn value_has_placeholder(value: &Value) -> bool {
    match value {
        Value::String(text) => is_placeholder(text),
        Value::Array(entries) => entries.iter().any(value_has_placeholder),
        Value::Object(fields) => fields.values().any(value_has_placeholder),
        _ => false,
    }
}

/// A placeholder in `input` that stands for a value this session no longer
/// holds. Fails closed when the session has no registered vault.
pub fn lost_placeholder(input: &Value, session_id: &str) -> Option<String> {
    lost_placeholder_skipping(input, session_id, None)
}

/// Like [`lost_placeholder`], optionally ignoring one top-level object key
/// (such as UI-only `"intent"` metadata not declared by the tool itself).
pub fn lost_placeholder_skipping(input: &Value, session_id: &str, skip_top_key: Option<&str>) -> Option<String> {
    if !value_has_placeholder(input) {
        return None;
    }
    session_vault_with(session_id, |vault| {
        find_lost_placeholder(input, skip_top_key, &|p| vault.reverse.contains_key(p))
    })
    .unwrap_or_else(|| find_lost_placeholder(input, skip_top_key, &|_| false))
}

fn minted_placeholder_body(body: &str) -> bool {
    body.split_once(':').is_some_and(|(label, base)| {
        !label.is_empty()
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
            && base.len() == 12
            && base.bytes().all(|b| PLACEHOLDER_BASE_ALPHABET.contains(&b))
    })
}

fn find_lost_placeholder(input: &Value, skip: Option<&str>, known: &impl Fn(&str) -> bool) -> Option<String> {
    match input {
        Value::String(text) if is_placeholder(text) => text
            .split("«SECRET:")
            .skip(1)
            .filter_map(|rest| rest.split_once('»'))
            .filter(|(body, _)| minted_placeholder_body(body))
            .find_map(|(body, _)| Some(format!("«SECRET:{body}»")).filter(|p| !known(p))),
        Value::Array(entries) => entries.iter().find_map(|e| find_lost_placeholder(e, None, known)),
        Value::Object(fields) => fields
            .iter()
            .filter(|(k, _)| skip != Some(k.as_str()))
            .find_map(|(_, v)| find_lost_placeholder(v, None, known)),
        _ => None,
    }
}
