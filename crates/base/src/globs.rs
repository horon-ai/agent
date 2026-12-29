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
        let mut spelled = vec![pattern.to_string()];
        let mut next = 0;
        while let Some(text) = spelled.get(next) {
            let alternatives = expand_first(text);
            // A pattern with braces stays too: a file may have them in its name.
            if next == 0 || alternatives.is_empty() {
                next += 1;
            } else {
                spelled.remove(next);
            }
            spelled.extend(alternatives);
            if spelled.len() > MAX_PATTERNS {
                return Err(PatternError {
                    pos: 0,
                    msg: "too many alternatives in braces",
                });
            }
        }
        spelled
            .iter()
            .map(|text| Pattern::new(text))
            .collect::<Result<_, _>>()
            .map(Self)
    }

    pub fn matches(&self, text: &str) -> bool {
        self.any(|pattern| pattern.matches(text))
    }

    /// Whether `test` holds for one of the alternatives.
    pub fn any(&self, test: impl FnMut(&Pattern) -> bool) -> bool {
        self.0.iter().any(test)
    }
}

/// The spellings of `pattern` with its first `{a,b}` replaced by each choice.
/// Empty when there is none: `{id}` is a name.
fn expand_first(pattern: &str) -> Vec<String> {
    for (open, _) in pattern.match_indices('{') {
        let inner = &pattern[open + 1..];
        let Some(close) = closing(inner) else { continue };
        let choices = split_list(&inner[..close]);
        if choices.len() < 2 {
            continue;
        }
        let (before, after) = (&pattern[..open], &inner[close + 1..]);
        return choices
            .iter()
            .map(|choice| format!("{before}{choice}{after}"))
            .collect();
    }
    Vec::new()
}

/// Where the brace that was opened before `text` closes.
fn closing(text: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (at, ch) in text.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' if depth == 0 => return Some(at),
            '}' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// The items of a comma-separated list; a comma inside braces belongs to its item.
pub fn split_list(text: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let (mut start, mut depth) = (0usize, 0usize);
    for (at, ch) in text.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                items.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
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
        assert!(Globs::new(&"{a,b}".repeat(9)).is_err());
        assert_eq!(split_list("*.{ts,tsx}, *.go"), ["*.{ts,tsx}", " *.go"]);
    }
}
