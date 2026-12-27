//! Paths that `mktemp` makes.
//!
//! `F=$(mktemp); echo hi > $F` writes to a file that did not exist a moment
//! before, yet a command substitution reads as "computed at runtime". An
//! assignment from a plain `mktemp` is given a stand-in name in the temporary
//! directory; whether the variable still holds it at the moment of use is then
//! for [`super::locals`] to decide, like for any other literal.

use super::RiskContext;
use super::paths::is_catastrophic_target;
use std::path::Path;

/// The stand-in for what `mktemp` prints.
pub(crate) const PATH: &str = "/tmp/horon-mktemp";

/// `source` with every `NAME=$(mktemp)` naming [`PATH`], or unchanged when any
/// `mktemp` in it is spelled another way: that one could be a function, an
/// alias or a template outside the temporary directory.
pub(crate) fn name(source: &str) -> String {
    let mentions = source.matches("mktemp").count();
    if mentions == 0 || source.contains("PATH=") {
        return source.to_string();
    }
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    let mut named = 0;
    while let Some(start) = rest.find("$(mktemp") {
        let (before, call) = rest.split_at(start);
        out.push_str(before);
        let Some(end) = call.find(')') else {
            break;
        };
        let (call, after) = (&call[2..end], &call[end + 1..]);
        let ends = after
            .strip_prefix('"')
            .unwrap_or(after)
            .chars()
            .next()
            .is_none_or(|c| c.is_whitespace() || matches!(c, ';' | '&' | '|'));
        if !ends || !assigns(before) || !call.split_whitespace().skip(1).all(is_plain_argument) {
            return source.to_string();
        }
        out.push_str(PATH);
        rest = after;
        named += 1;
    }
    if named != mentions {
        return source.to_string();
    }
    out.push_str(rest);
    out
}

/// Whether the text before a substitution ends in `NAME=` or `NAME="`.
fn assigns(before: &str) -> bool {
    before
        .strip_suffix('"')
        .unwrap_or(before)
        .strip_suffix('=')
        .is_some_and(|name| name.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
}

fn is_plain_argument(argument: &str) -> bool {
    argument == "-d"
        || (argument.starts_with("/tmp/")
            && !argument.contains("..")
            && argument
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_')))
}

/// Whether `$D{tail}` still does no great harm when `mktemp` failed and left
/// the variable empty, so that the tail names a path from the root.
pub(crate) fn safe_when_unset(tail: &str, ctx: &RiskContext) -> bool {
    tail.is_empty() || !(tail.contains(['*', '?', '$', '`']) || is_catastrophic_target(Path::new(tail), ctx))
}
