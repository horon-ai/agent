//! Literal values a command gives its own shell variables.
//!
//! `D=$HORON_AGENT_SCRATCH_DIR/run; cat > $D/a.py` writes to a path that is
//! fully known before the command runs, yet a target spelled `$D/a.py` reads as
//! "computed at runtime" and every such command stops for a justification. This
//! module resolves exactly that case and nothing looser: a variable whose value
//! could differ from the literal at the moment of use stays unknown, so the
//! path layer keeps treating it as risky.
//!
//! A variable is resolved only when every condition below holds. Each one
//! closes a way the real value could differ from the one read here:
//!
//! - it is assigned exactly once, in a segment made only of assignments, at the
//!   top level (not inside `if`/`case`/a loop/a `{}` group/a subshell) and not
//!   after `&&`, `||`, `|` or `(`, so the assignment always runs in this shell;
//! - the value is one literal word with no whitespace, glob, quote, `$` or
//!   backtick left after resolving `$HOME`, `$HORON_AGENT_SCRATCH_DIR`, `~` and
//!   earlier resolved variables, so word splitting and globbing cannot change it;
//! - the name appears nowhere else except as `$NAME` or `${NAME}`, which rules
//!   out `read NAME`, `for NAME in`, `unset NAME`, `${NAME:=...}`, `printf -v`,
//!   a second assignment and every other spelling that could rebind it;
//! - the command does not `source`, `.` or `eval` anything and never names
//!   `IFS`, any of which can rebind a variable or change how it splits;
//! - only uses in a later segment are replaced, because a use before the
//!   assignment sees the old (possibly empty) value.

use super::RiskContext;
use super::tokenize::Token;

/// Names never resolved here. The first two take their meaning from the
/// trusted context; the rest are set by the shell itself without the name being
/// written (`cd` sets `PWD`, `read` sets `REPLY`, every command sets `_`), so a
/// literal assignment says nothing about their value at the moment of use.
const UNRESOLVED_NAMES: &[&str] = &[
    "HOME",
    "HORON_AGENT_SCRATCH_DIR",
    "PWD",
    "OLDPWD",
    "REPLY",
    "_",
    "OPTARG",
    "OPTIND",
    "MAPFILE",
    "DIRSTACK",
    "RANDOM",
    "SRANDOM",
    "SECONDS",
    "LINENO",
    "HISTCMD",
    "PIPESTATUS",
    "COLUMNS",
    "LINES",
    "PPID",
    "UID",
    "EUID",
    "SHLVL",
    "CDPATH",
    "EPOCHREALTIME",
    "EPOCHSECONDS",
    "FUNCNAME",
    "GROUPS",
    "reply",
    "match",
    "mbegin",
    "mend",
    "argv",
    "path",
    "cdpath",
    "fpath",
    "status",
    "pipestatus",
];

/// Prefixes of shell-maintained variable families.
const UNRESOLVED_PREFIXES: &[&str] = &["BASH", "ZSH", "COMP_", "COPROC", "MATCH"];

/// Builtins that can rebind a variable through an argument rather than a
/// `NAME=` word (`read NAME`, `printf -v NAME`, `declare -n ref=NAME`). Their
/// operands may be quoted or computed, so their presence anywhere leaves every
/// variable unresolved.
const REBINDERS: &[&str] = &[
    "read",
    "mapfile",
    "readarray",
    "declare",
    "typeset",
    "local",
    "unset",
    "getopts",
    "let",
    "trap",
    "alias",
    "vared",
    "zparseopts",
    "coproc",
];

/// Builtins that rebind a variable only with a naming option (`printf -v NAME`,
/// `wait -p NAME`), so the common output-only forms stay resolvable.
const OPTION_REBINDERS: &[(&str, char)] = &[("printf", 'v'), ("wait", 'p')];

/// Words that open a compound command in command position.
const OPENERS: &[&str] = &["if", "case", "while", "until", "for", "select", "{", "function"];

/// Words that close one.
const CLOSERS: &[&str] = &["fi", "esac", "done", "}"];

/// Grammar words that may precede the command in a segment.
const CONTROL_PREFIXES: &[&str] = &["then", "do", "else", "elif", "!"];

/// Words that run text as shell source in the current shell. `.` only counts in
/// command position, because it is also the most common path operand.
pub(crate) const SOURCE_RUNNERS: &[&str] = &["source", ".", "eval"];

/// Programs that run the word after them as the command (`builtin eval`).
const COMMAND_WRAPPERS: &[&str] = &[
    "time",
    "command",
    "builtin",
    "exec",
    "nohup",
    "nice",
    "env",
    "sudo",
    "doas",
    "timeout",
    "stdbuf",
    "setsid",
    "noglob",
    "nocorrect",
    "xargs",
];

/// Separators after which an assignment segment is certain to run here.
const UNCONDITIONAL_BEFORE: &[&str] = &[";", "\n"];

/// Separators that may follow an assignment segment without moving it into a
/// subshell.
const UNCONDITIONAL_AFTER: &[&str] = &[";", "\n", "&&", "||"];

/// One resolved variable: its name, value, and the segment that assigned it.
struct Local {
    name: String,
    value: String,
    segment: usize,
}

/// The variables resolved for one command.
pub(crate) struct Locals {
    values: Vec<Local>,
}

/// A segment as `split_segments` numbers it, with the separators around it.
pub(crate) struct Segment {
    pub(crate) tokens: Vec<Token>,
    before: Option<String>,
    after: Option<String>,
    /// Inside `( ... )` or `$( ... )`, where an assignment is a subshell's.
    in_parens: bool,
}

impl Locals {
    /// Resolve the command's literal variables.
    ///
    /// `separated` is the raw token stream; `scan_text` is the command with
    /// heredoc bodies removed, which is the text the shell parses.
    pub(crate) fn collect(separated: &[Token], scan_text: &str, ctx: &RiskContext) -> Self {
        let none = Self { values: Vec::new() };
        let words: Vec<&str> = separated.iter().map(|token| token.text.as_str()).collect();
        if may_rebind(&words, scan_text) {
            return none;
        }
        let segments = segments(separated);
        let mut depth: i32 = 0;
        let mut values: Vec<Local> = Vec::new();
        for (index, segment) in segments.iter().enumerate() {
            let command = command_word(&segment.tokens);
            if command.is_some_and(|word| SOURCE_RUNNERS.contains(&word)) {
                return none;
            }
            let top_level = depth == 0;
            // An opener anywhere in the segment counts (`time if`, `! while`):
            // over-counting only keeps later assignments unresolved. A closer
            // counts only in command position, so `echo fi` cannot close a block.
            depth += segment
                .tokens
                .iter()
                .filter(|token| !token.is_operator && OPENERS.contains(&token.text.as_str()))
                .count() as i32;
            if first_word(&segment.tokens).is_some_and(|word| CLOSERS.contains(&word)) {
                depth -= 1;
            }
            if depth < 0 {
                // Unbalanced grammar: the nesting is not understood, so no
                // assignment in this command can be called top-level.
                return none;
            }
            if !top_level
                || segment.in_parens
                || !segment
                    .before
                    .as_deref()
                    .is_none_or(|sep| UNCONDITIONAL_BEFORE.contains(&sep))
                || !segment
                    .after
                    .as_deref()
                    .is_none_or(|sep| UNCONDITIONAL_AFTER.contains(&sep))
            {
                continue;
            }
            let Some(assignments) = assignments(&segment.tokens) else {
                continue;
            };
            for (name, raw) in assignments {
                let value = resolve(raw, &values, index, ctx);
                values.retain(|local| local.name != name);
                if let Some(value) = value.filter(|value| is_literal_path(value))
                    && !is_unresolved_name(name)
                    && bound_once(scan_text, name)
                    && words.iter().map(|word| bound_count(word, name)).sum::<Option<usize>>() == Some(1)
                {
                    values.push(Local {
                        name: name.to_string(),
                        value,
                        segment: index,
                    });
                }
            }
        }
        Self { values }
    }

    /// The segment with each later use of a resolved variable replaced by its
    /// value. Segment numbers are the ones `split_segments` produces.
    pub(crate) fn substitute(&self, index: usize, segment: Vec<Token>, ctx: &RiskContext) -> Vec<Token> {
        if self.values.is_empty() {
            return segment;
        }
        segment
            .into_iter()
            .map(|mut token| {
                if let Some(text) = replace_leading(&token.text, &self.values, index, ctx) {
                    token.text = text;
                }
                token
            })
            .collect()
    }
}

/// Whether the command holds anything that can rebind a variable without
/// spelling `NAME=`, or change how one splits.
///
/// Quote removal can assemble a name the raw text never spells (`I''FS`,
/// `DI''R`), so both the raw text and the resolved words are checked.
pub(crate) fn may_rebind(words: &[&str], scan_text: &str) -> bool {
    scan_text.contains("IFS")
        || words
            .iter()
            .any(|word| word.contains("IFS") || REBINDERS.contains(word) || *word == "eval" || *word == "source")
        || OPTION_REBINDERS.iter().any(|(program, option)| {
            words.contains(program)
                && words
                    .iter()
                    .any(|word| word.starts_with('-') && !word.starts_with("--") && word.contains(*option))
        })
}

/// Number segments exactly as `split_segments` does, keeping the separators.
pub(crate) fn segments(tokens: &[Token]) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut current: Vec<Token> = Vec::new();
    let mut before: Option<String> = None;
    // Depth of `(` around the current segment. Once a `)` has no opener the
    // nesting is not understood, and every later segment counts as nested.
    let mut parens: i32 = 0;
    let mut unbalanced = false;
    let mut in_parens = false;
    for token in tokens {
        if token.is_operator && super::tokenize::is_segment_separator(&token.text) {
            if current.is_empty() {
                // `split_segments` skips empty segments; the separator still
                // conditions whatever comes next, so the stricter one is kept.
                before = Some(stricter(before.take(), &token.text));
            } else {
                out.push(Segment {
                    tokens: std::mem::take(&mut current),
                    before: before.take(),
                    after: Some(token.text.clone()),
                    in_parens,
                });
                before = Some(token.text.clone());
            }
            match token.text.as_str() {
                "(" => parens += 1,
                ")" => parens -= 1,
                _ => {}
            }
            unbalanced |= parens < 0;
            in_parens = unbalanced || parens > 0;
            continue;
        }
        if current.is_empty() {
            in_parens = unbalanced || parens > 0;
        }
        current.push(token.clone());
    }
    if !current.is_empty() {
        out.push(Segment {
            tokens: current,
            before,
            after: None,
            in_parens,
        });
    }
    out
}

/// Of two separators in a row, the one that does not guarantee execution.
fn stricter(previous: Option<String>, next: &str) -> String {
    match previous {
        Some(previous) if !UNCONDITIONAL_BEFORE.contains(&previous.as_str()) => previous,
        _ => next.to_string(),
    }
}

/// The first word past grammar prefixes, where a block closer stands.
pub(crate) fn first_word(tokens: &[Token]) -> Option<&str> {
    tokens
        .iter()
        .map(|token| token.text.as_str())
        .find(|word| !CONTROL_PREFIXES.contains(word))
}

/// The word in command position, past grammar prefixes, prefix assignments,
/// redirects, and wrappers with their options.
pub(crate) fn command_word(tokens: &[Token]) -> Option<&str> {
    tokens
        .iter()
        .filter(|token| !token.is_operator && !token.is_redirect_operand)
        .map(|token| token.text.as_str())
        .find(|word| {
            !CONTROL_PREFIXES.contains(word)
                && !COMMAND_WRAPPERS.contains(word)
                && !word.starts_with('-')
                && !word.contains('=')
                && !word.chars().all(|c| c.is_ascii_digit())
        })
}

pub(crate) fn is_unresolved_name(name: &str) -> bool {
    UNRESOLVED_NAMES.contains(&name) || UNRESOLVED_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// The `NAME=VALUE` pairs of a segment made only of assignments.
fn assignments(tokens: &[Token]) -> Option<Vec<(&str, &str)>> {
    let mut words = tokens;
    if let Some(first) = words.first()
        && matches!(first.text.as_str(), "export" | "readonly")
        && words.len() > 1
    {
        words = &words[1..];
    }
    let mut pairs = Vec::with_capacity(words.len());
    for token in words {
        if token.is_operator || token.is_truncating_redirect_target {
            return None;
        }
        let (name, value) = token.text.split_once('=')?;
        if !is_identifier(name) {
            return None;
        }
        pairs.push((name, value));
    }
    (!pairs.is_empty()).then_some(pairs)
}

pub(crate) fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(crate) fn is_identifier_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Resolve a value's leading variable the same way a later use is resolved.
fn resolve(raw: &str, values: &[Local], index: usize, ctx: &RiskContext) -> Option<String> {
    let text = replace_leading(raw, values, index + 1, ctx).unwrap_or_else(|| raw.to_string());
    Some(super::paths::expand_known_prefix(&text, ctx))
}

/// A value that word splitting and globbing leave unchanged.
pub(crate) fn is_literal_path(value: &str) -> bool {
    !value.is_empty()
        && !value.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '$' | '`'
                        | '*'
                        | '?'
                        | '['
                        | ']'
                        | '{'
                        | '}'
                        | '('
                        | ')'
                        | '<'
                        | '>'
                        | '|'
                        | ';'
                        | '&'
                        | '!'
                        | '\''
                        | '"'
                        | '\\'
                        | '~'
                )
        })
}

/// `$NAME` or `${NAME}` at the start of `text`, followed by its end or `/`,
/// replaced by the value of a variable assigned before segment `index`.
fn replace_leading(text: &str, values: &[Local], index: usize, ctx: &RiskContext) -> Option<String> {
    let rest = text.strip_prefix('$')?;
    let (name, tail) = match rest.strip_prefix('{') {
        Some(braced) => {
            let (name, tail) = braced.split_once('}')?;
            (name, tail)
        }
        None => {
            let end = rest.find(|c: char| !is_identifier_char(c)).unwrap_or(rest.len());
            rest.split_at(end)
        }
    };
    if !(tail.is_empty() || tail.starts_with('/')) {
        return None;
    }
    let local = values
        .iter()
        .find(|local| local.name == name && local.segment < index)?;
    if let Some(below) = local.value.strip_prefix(super::fresh_paths::PATH)
        && !super::fresh_paths::safe_when_unset(&format!("{below}{tail}"), ctx)
    {
        return None;
    }
    Some(format!("{}{tail}", local.value))
}

/// Whether `name` occurs exactly once as `NAME=` and otherwise only as a
/// `$NAME` or `${NAME}` reference in the shell text.
fn bound_once(text: &str, name: &str) -> bool {
    bound_count(text, name) == Some(1)
}

/// How many `NAME=` assignments `text` holds, or `None` when the name also
/// appears in any form other than a `$NAME` or `${NAME}` reference.
pub(crate) fn bound_count(text: &str, name: &str) -> Option<usize> {
    let mut assignments = 0;
    for (start, _) in text.match_indices(name) {
        let end = start + name.len();
        let before = text[..start].chars().next_back();
        let after = text[end..].chars().next();
        if before.is_some_and(is_identifier_char) || after.is_some_and(is_identifier_char) {
            continue;
        }
        if before == Some('$') {
            continue;
        }
        if before == Some('{') && text[..start].ends_with("${") && after == Some('}') {
            continue;
        }
        if after == Some('=') {
            assignments += 1;
            continue;
        }
        return None;
    }
    Some(assignments)
}

#[cfg(test)]
#[path = "locals_tests.rs"]
mod tests;
