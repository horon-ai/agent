//! What compatible servers get wrong in the same way on every wire.

use std::borrow::Cow;
use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

/// Longest body kept in case it turns out to be no event stream.
pub(crate) const MAX_PLAIN_BODY_BYTES: usize = 8 * 1024 * 1024;

/// The closing frame Chat Completions defines, which gateways send on the other
/// wires too.
pub(super) const DONE_SENTINEL: &str = "[DONE]";

/// The ids of one response's tool calls, unique also against other responses.
pub(super) struct CallIds {
    prefix: &'static str,
    stamp: u128,
    next: u32,
    taken: HashSet<String>,
}

impl CallIds {
    pub(super) fn new(prefix: &'static str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        Self {
            prefix,
            stamp,
            next: 0,
            taken: HashSet::new(),
        }
    }

    /// `given`, or an id of this wire's own when it is missing or already names
    /// another call. Two calls under one id would run as one.
    pub(super) fn take(&mut self, given: Option<String>) -> String {
        if let Some(id) = given.filter(|id| !id.is_empty())
            && self.taken.insert(id.clone())
        {
            return id;
        }
        let id = format!("{}{:x}_{}", self.prefix, self.stamp, self.next);
        self.next = self.next.saturating_add(1);
        id
    }
}

/// `data` with every `\uD800`-`\uDFFF` escape that has no partner replaced by
/// `\uFFFD`.
///
/// A gateway that cuts text by UTF-16 units splits an emoji across two chunks.
/// Each half is a valid JavaScript string and no valid JSON text here, so the
/// whole reply would be lost over one character.
pub(crate) fn pair_surrogates(data: &str) -> Cow<'_, str> {
    if !data.contains("\\ud") && !data.contains("\\uD") {
        return Cow::Borrowed(data);
    }
    let bytes = data.as_bytes();
    // The UTF-16 unit an escape at `at` stands for, or 0 where there is none.
    let unit = |at: usize| match data.get(at..at + 6) {
        Some(escape) if escape.starts_with("\\u") => u16::from_str_radix(&escape[2..], 16).unwrap_or(0),
        _ => 0,
    };
    let mut lone = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] != b'\\' {
            at += 1;
            continue;
        }
        match unit(at) {
            0xD800..=0xDBFF if matches!(unit(at + 6), 0xDC00..=0xDFFF) => at += 12,
            0xD800..=0xDFFF => {
                lone.push(at);
                at += 6;
            }
            _ => at += 2,
        }
    }
    if lone.is_empty() {
        return Cow::Borrowed(data);
    }
    let mut fixed = data.to_string();
    for at in lone {
        fixed.replace_range(at..at + 6, "\\ufffd");
    }
    Cow::Owned(fixed)
}

#[cfg(test)]
#[path = "tolerance_tests.rs"]
mod tolerance_tests;
