//! Glob patterns with alternatives: `**/*.{ts,tsx}`.
//!
//! The `glob` crate reads braces as plain characters, so a pattern that works
//! in an editor or a shell would match nothing here and say nothing about it.

use glob::{Pattern, PatternError};

/// More alternatives than this in one pattern are a mistake.
const MAX_PATTERNS: usize = 256;

/// One pattern as written, with a compiled form for each of its alternatives.
#[derive(Debug, Clone)]
pub struct Globs(Vec<Pattern>);

impl Globs {
    pub fn new(pattern: &str) -> Result<Self, PatternError> {
        Self::new_with(pattern, str::to_owned)
    }

    /// Compile `pattern` after expanding brace alternatives, applying
    /// `transform` to each expanded spelling before handing it to
    /// [`Pattern::new`].
    ///
    /// Callers that prepend a directory (such as `~/` expansion in
    /// `restricted_paths`) use this so `{~/.ssh/**,~/.aws/**}` expands each
    /// home-relative arm and a `$HOME` containing `{a,b}` is never re-expanded.
    pub fn new_with(pattern: &str, mut transform: impl FnMut(&str) -> String) -> Result<Self, PatternError> {
        if !pattern.contains('{') {
            return Ok(Self(vec![Pattern::new(&transform(pattern))?]));
        }
        let mut expanded = vec![pattern.to_string()];
        let mut next = 0;
        while next < expanded.len() {
            let max_choices = MAX_PATTERNS - expanded.len() + 1;
            match expand_first(&expanded[next], max_choices)? {
                Some(alternatives) => {
                    expanded.remove(next);
                    expanded.extend(alternatives);
                }
                None => next += 1,
            }
        }
        let had_expansion = expanded.len() > 1;
        let mut compiled = Vec::with_capacity(expanded.len() + usize::from(had_expansion));
        if had_expansion {
            // A pattern with braces stays too: a file may have them in its name.
            compiled.push(Pattern::new(&transform(pattern))?);
        }
        for text in &expanded {
            compiled.push(Pattern::new(&transform(text))?);
        }
        Ok(Self(compiled))
    }

    pub fn matches(&self, text: &str) -> bool {
        self.any(|pattern| pattern.matches(text))
    }

    /// Whether `test` holds for one of the alternatives.
    pub fn any(&self, test: impl FnMut(&Pattern) -> bool) -> bool {
        self.0.iter().any(test)
    }
}

fn too_many(pos: usize) -> PatternError {
    PatternError {
        pos,
        msg: "too many alternatives in braces",
    }
}

/// Skip a `[...]` character class starting at `open`, following `glob` syntax
/// where a leading `!`/`^` and a leading `]` are literal class members.
/// Returns `open + 1` when no closing `]` exists.
fn advance_bracket(bytes: &[u8], open: usize) -> usize {
    let mut i = open + 1;
    if matches!(bytes.get(i), Some(b'!' | b'^')) {
        i += 1;
    }
    if bytes.get(i) == Some(&b']') {
        i += 1;
    }
    while i < bytes.len() {
        if bytes[i] == b']' {
            return i + 1;
        }
        i += 1;
    }
    open + 1
}

/// The spellings of `pattern` with its outermost first `{a,b}` replaced by each
/// choice, bounded by `max_choices` before allocating any expanded string.
/// Returns `Ok(None)` when there is no brace group with alternatives (`{id}` is a name).
fn expand_first(pattern: &str, max_choices: usize) -> Result<Option<Vec<String>>, PatternError> {
    let bytes = pattern.as_bytes();
    let mut stack: Vec<(usize, bool)> = Vec::new();
    let mut best: Option<(usize, usize)> = None;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'[' => {
                i = advance_bracket(bytes, i);
                continue;
            }
            b'{' => stack.push((i, false)),
            b',' => {
                if let Some(top) = stack.last_mut() {
                    top.1 = true;
                }
            }
            b'}' => {
                if let Some((open, has_comma)) = stack.pop()
                    && has_comma
                    && best.is_none_or(|(best_open, _)| open < best_open)
                {
                    best = Some((open, i));
                }
            }
            _ => {}
        }
        i += 1;
    }
    let Some((open, close)) = best else {
        return Ok(None);
    };
    let choices = split_list_bounded(&pattern[open + 1..close], max_choices, open)?;
    let (before, after) = (&pattern[..open], &pattern[close + 1..]);
    Ok(Some(
        choices
            .into_iter()
            .map(|choice| format!("{before}{choice}{after}"))
            .collect(),
    ))
}

fn split_list_bounded(text: &str, max_items: usize, error_pos: usize) -> Result<Vec<&str>, PatternError> {
    let bytes = text.as_bytes();
    let mut items = Vec::new();
    let (mut start, mut depth, mut i) = (0usize, 0usize, 0usize);
    while i < bytes.len() {
        match bytes[i] {
            b'[' => {
                i = advance_bracket(bytes, i);
                continue;
            }
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                if items.len() + 1 >= max_items {
                    return Err(too_many(error_pos));
                }
                items.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    items.push(&text[start..]);
    Ok(items)
}

/// The items of a comma-separated list; commas inside `{...}` or `[...]` belong
/// to their item.
pub fn split_list(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut items = Vec::new();
    let (mut start, mut depth, mut i) = (0usize, 0usize, 0usize);
    while i < bytes.len() {
        match bytes[i] {
            b'[' => {
                i = advance_bracket(bytes, i);
                continue;
            }
            b'{' => depth += 1,
            b'}' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                items.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    items.push(&text[start..]);
    items
}

#[cfg(test)]
mod tests {
    use super::{Globs, split_list};

    #[test]
    fn alternatives_in_braces_match_and_other_braces_are_names() {
        let code = Globs::new("src/**/*.{ts,m{j,t}s}").unwrap();
        for path in ["src/a.ts", "src/x/a.mjs", "src/a.mts"] {
            assert!(code.matches(path), "{path}");
        }
        assert!(!code.matches("src/a.js") && !code.matches("src/a.{ts"));
        assert!(Globs::new("pages/{id}.ts").unwrap().matches("pages/{id}.ts"));
        assert!(Globs::new("{a,b}").unwrap().matches("{a,b}"));
        assert!(Globs::new("{a,b}{c").unwrap().matches("b{c"));
        // 256 expanded alternatives succeed; 512 fail without OOM amplification.
        assert!(Globs::new(&"{a,b}".repeat(8)).is_ok());
        assert!(Globs::new(&"{a,b}".repeat(9)).is_err());
        let huge_commas = format!("{}{{{}}}", "a".repeat(16_384), ",".repeat(2_000));
        assert!(Globs::new(&huge_commas).is_err());
        assert!(Globs::new(&"{".repeat(10_000)).is_ok());
        assert_eq!(split_list("*.{ts,tsx}, *.go"), ["*.{ts,tsx}", " *.go"]);
    }

    #[test]
    fn character_classes_shield_braces_and_commas() {
        let class_braces = Globs::new("file[{,}]bar").unwrap();
        for path in ["file{bar", "file,bar", "file}bar"] {
            assert!(class_braces.matches(path), "{path}");
        }
        assert!(!class_braces.matches("fileabar"));

        let escaped_literal = Globs::new("[{]a,b[}]").unwrap();
        assert!(escaped_literal.matches("{a,b}"));
        assert!(!escaped_literal.matches("a"));

        let nested_class = Globs::new("{a[b,c]d,e}").unwrap();
        for path in ["abd", "acd", "a,d", "e"] {
            assert!(nested_class.matches(path), "{path}");
        }
        assert!(!nested_class.matches("ad"));

        assert_eq!(split_list("a[,b], c"), ["a[,b]", " c"]);
    }
}
