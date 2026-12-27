//! The words a `for` loop gives its variable.
//!
//! `for f in a b; do echo $f > gen_$f.txt; done` writes to two files that are
//! known before it runs. Its body is judged once for each word, wherever in a
//! path the variable stands. Nothing looser is resolved: every word has to be a
//! literal, the name may not be bound any other way, and only uses between `do`
//! and `done` count, because a loop that never ran leaves the variable unset.

use super::RiskContext;
use super::locals::{
    SOURCE_RUNNERS, bound_count, command_word, first_word, is_identifier, is_identifier_char, is_literal_path,
    is_unresolved_name, may_rebind, segments,
};
use super::tokenize::Token;
use std::ops::Range;

/// Longest word list judged word by word; a longer one stays unknown.
const MAX_WORDS: usize = 32;

struct Loop {
    name: String,
    words: Vec<String>,
    /// The segments between `do` and `done`.
    body: Range<usize>,
}

/// The loops of one command whose words are all known.
pub(crate) struct Loops(Vec<Loop>);

impl Loops {
    pub(crate) fn collect(separated: &[Token], scan_text: &str, ctx: &RiskContext) -> Self {
        let words: Vec<&str> = separated.iter().map(|token| token.text.as_str()).collect();
        let segments = segments(separated);
        if may_rebind(&words, scan_text)
            || segments
                .iter()
                .any(|segment| command_word(&segment.tokens).is_some_and(|word| SOURCE_RUNNERS.contains(&word)))
        {
            return Self(Vec::new());
        }
        let mut loops = Vec::new();
        for (index, segment) in segments.iter().enumerate() {
            let Some((name, values)) = header(&segment.tokens) else {
                continue;
            };
            let values: Vec<String> = values
                .iter()
                .map(|word| super::paths::expand_known_prefix(word, ctx))
                .collect();
            // The header holds the one spelling of the name that is no use of it.
            let others = scan_text.replacen(&format!("for {name} in"), "", 1);
            if values.is_empty()
                || values.len() > MAX_WORDS
                || !values.iter().all(|value| is_literal_path(value))
                || is_unresolved_name(name)
                || bound_count(&others, name) != Some(0)
                || !words_only_use(&words, name)
            {
                continue;
            }
            let mut depth = 0usize;
            let Some(done) = segments.iter().enumerate().skip(index + 1).find_map(|(at, later)| {
                match first_word(&later.tokens) {
                    Some("for" | "while" | "until" | "select") => depth += 1,
                    Some("done") if depth == 0 => return Some(at),
                    Some("done") => depth -= 1,
                    _ => {}
                }
                None
            }) else {
                continue;
            };
            loops.push(Loop {
                name: name.to_string(),
                words: values,
                body: index + 1..done,
            });
        }
        Self(loops)
    }

    /// `segment` once for each word of the loops around it.
    pub(crate) fn variants(&self, index: usize, segment: Vec<Token>) -> Vec<Vec<Token>> {
        let mut variants = vec![segment];
        for known in self.0.iter().filter(|known| known.body.contains(&index)) {
            let used = variants
                .iter()
                .flatten()
                .any(|token| replace(&token.text, &known.name, "").is_some());
            if !used || variants.len() * known.words.len() > MAX_WORDS {
                continue;
            }
            variants = known
                .words
                .iter()
                .flat_map(|word| {
                    variants.iter().map(|segment| {
                        segment
                            .iter()
                            .map(|token| {
                                let mut token = token.clone();
                                if let Some(text) = replace(&token.text, &known.name, word) {
                                    token.text = text;
                                }
                                token
                            })
                            .collect()
                    })
                })
                .collect();
        }
        variants
    }
}

/// The variable and the words of `for NAME in WORD...`.
fn header(tokens: &[Token]) -> Option<(&str, Vec<&str>)> {
    let start = tokens.iter().position(|token| token.text == "for")?;
    if first_word(tokens) != Some("for") {
        return None;
    }
    let [name, keyword, words @ ..] = &tokens[start + 1..] else {
        return None;
    };
    let plain = words.iter().all(|word| !word.is_operator && !word.is_redirect_operand);
    (is_identifier(&name.text) && keyword.text == "in" && plain).then(|| {
        (
            name.text.as_str(),
            words.iter().map(|word| word.text.as_str()).collect(),
        )
    })
}

/// Whether quote removal assembles no second binding of `name`: one bare
/// spelling, in the header, and references.
fn words_only_use(words: &[&str], name: &str) -> bool {
    let bare = words.iter().filter(|word| **word == name).count();
    bare == 1
        && words
            .iter()
            .filter(|word| **word != name)
            .all(|word| bound_count(word, name) == Some(0))
}

/// `text` with every `$NAME` and `${NAME}` replaced, or `None` without one.
fn replace(text: &str, name: &str, value: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut replaced = false;
    while let Some(start) = rest.find('$') {
        let (before, reference) = rest.split_at(start);
        out.push_str(before);
        let after = reference[1..]
            .strip_prefix('{')
            .and_then(|braced| braced.strip_prefix(name)?.strip_prefix('}'))
            .or_else(|| {
                let after = reference[1..].strip_prefix(name)?;
                (!after.starts_with(is_identifier_char)).then_some(after)
            });
        match after {
            Some(after) => {
                out.push_str(value);
                rest = after;
                replaced = true;
            }
            None => {
                out.push('$');
                rest = &reference[1..];
            }
        }
    }
    out.push_str(rest);
    replaced.then_some(out)
}
