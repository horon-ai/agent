//! Fuzzy matching for the slash popup and the pickers.
//!
//! The matcher answers one question: where the characters of a needle appear, in
//! order, in a candidate, and how good that hit is. It reports character indices
//! rather than bytes so a caller can cut a candidate at a matched character
//! without landing inside a multi-byte glyph.

use std::borrow::Cow;

use unicode_normalization::{UnicodeNormalization, is_nfc};

/// A bonus for a candidate the needle spells out whole.
const EXACT: i32 = 100_000;
/// A bonus for a candidate that starts with the needle.
const PREFIX: i32 = 10_000;
/// A bonus for a hit that starts a word: `/mdl` ranks `model` over a name that
/// only holds the letters further in.
const BOUNDARY: i32 = 1_000;
/// A bonus per pair of adjacent characters, so a tight hit outranks a loose one.
const CONSECUTIVE: i32 = 100;

/// One hit: how good it is, and which characters of the candidate it used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Match {
    /// Higher is better; comparable only between candidates for one needle.
    pub score: i32,
    /// Character indices into the candidate, ascending.
    pub positions: Vec<usize>,
}

/// The one of `names` that needs the fewest changes to become `typed`, if that
/// is few enough for a typo.
pub(crate) fn closest<'a>(typed: &str, names: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    if typed.is_empty() {
        return None;
    }
    let typed = typed.to_lowercase();
    names
        .into_iter()
        .map(|name| (distance(&typed, &name.to_lowercase()), name))
        .filter(|(changes, name)| *changes <= name.chars().count() / 3)
        .min_by_key(|(changes, _)| *changes)
        .map(|(_, name)| name)
}

/// How many letters to add, drop, replace or swap with their neighbour to get
/// from `a` to `b`.
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut rows = vec![(0..=b.len()).collect::<Vec<usize>>()];
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let replaced = rows[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]);
            let mut least = replaced.min(rows[i - 1][j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                least = least.min(rows[i - 2][j - 2] + 1);
            }
            row.push(least);
        }
        rows.push(row);
    }
    rows[a.len()][b.len()]
}

/// `text` with whole letters. macOS stores `한글` or `é` of a file name in
/// pieces, and a reader types it whole.
pub(crate) fn composed(text: &str) -> Cow<'_, str> {
    if text.is_ascii() || is_nfc(text) {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.nfc().collect())
    }
}

/// Score `needle` against `candidate` without allocating matched positions.
pub(crate) fn score(needle: &str, candidate: &str) -> Option<i32> {
    best_hit(needle, candidate).map(|(score, _, _)| score)
}

/// Find `needle` in `candidate`, case-insensitively, as a subsequence.
///
/// An empty needle matches every candidate with no positions, and a candidate
/// shorter than the needle matches nothing. Ranks, best first: an exact
/// spelling, a prefix, a hit that starts a word, then any subsequence; among
/// the hits that start a word or later, adjacent characters and a shorter
/// candidate score higher. Every prefix hit carries the same score, so their
/// relative order is the caller's to keep.
pub(crate) fn find(needle: &str, candidate: &str) -> Option<Match> {
    if needle.is_empty() {
        return Some(Match {
            score: 0,
            positions: Vec::new(),
        });
    }
    let (score, start, byte_start) = best_hit(needle, candidate)?;
    let mut positions = Vec::with_capacity(needle.len());
    // The walk is the one the score came from, so it reproduces the winning
    // positions without re-scanning from the start of the candidate.
    if !greedy(needle, candidate, byte_start, start, &mut positions) {
        return None;
    }
    Some(Match { score, positions })
}

/// Return `(best_score, winning_char_start, winning_byte_start)` without allocating.
fn best_hit(needle: &str, candidate: &str) -> Option<(i32, usize, usize)> {
    let mut wanted = needle.chars();
    let Some(first) = wanted.next() else {
        return Some((0, 0, 0));
    };
    let needle_len = if needle.is_ascii() {
        needle.len()
    } else {
        1 + wanted.count()
    };
    let candidate_len = if candidate.is_ascii() {
        candidate.len()
    } else {
        candidate.chars().count()
    };
    if candidate_len < needle_len {
        return None;
    }
    let mut best: Option<(i32, usize, usize)> = None;
    let mut previous: Option<char> = None;
    for (start, (byte_start, character)) in candidate.char_indices().enumerate() {
        if same(character, first) {
            let Some(runs) = greedy_runs(needle, candidate, byte_start, start) else {
                // Any later occurrence of `first` has strictly less suffix left,
                // so no subsequent start can match either.
                break;
            };
            let prefix = start == 0 && runs + 1 == needle_len;
            let mut score = i32::try_from(runs).unwrap_or(i32::MAX).saturating_mul(CONSECUTIVE);
            if prefix {
                score += PREFIX;
                if needle_len == candidate_len {
                    score += EXACT;
                }
            } else {
                if start == 0 || previous.is_some_and(is_separator) {
                    score += BOUNDARY;
                }
                score -= i32::try_from(candidate_len).unwrap_or(i32::MAX);
            }
            if best.is_none_or(|(found, _, _)| score > found) {
                best = Some((score, start, byte_start));
            }
        }
        previous = Some(character);
    }
    best
}

/// Walk `needle` greedily from `byte_start` and count adjacent matched pairs,
/// without allocating a positions buffer.
fn greedy_runs(needle: &str, candidate: &str, byte_start: usize, start_char: usize) -> Option<usize> {
    let mut wanted = needle.chars();
    let Some(mut current) = wanted.next() else {
        return Some(0);
    };
    let mut runs = 0usize;
    let mut prev_pos: Option<usize> = None;
    for (offset, character) in candidate[byte_start..].chars().enumerate() {
        if same(current, character) {
            let pos = start_char + offset;
            if prev_pos.is_some_and(|last| last + 1 == pos) {
                runs += 1;
            }
            prev_pos = Some(pos);
            match wanted.next() {
                Some(next) => current = next,
                None => return Some(runs),
            }
        }
    }
    None
}

/// Collect the positions a left-to-right walk from `byte_start` uses, if it finishes.
///
/// Greedy is enough here because the caller tries every occurrence of the first
/// character, and the earliest hit for each of them covers the tighter clusters
/// a later occurrence would find.
fn greedy(needle: &str, candidate: &str, byte_start: usize, start_char: usize, positions: &mut Vec<usize>) -> bool {
    positions.clear();
    let mut wanted = needle.chars();
    let Some(mut current) = wanted.next() else {
        return true;
    };
    for (offset, character) in candidate[byte_start..].chars().enumerate() {
        if same(current, character) {
            positions.push(start_char + offset);
            match wanted.next() {
                Some(next) => current = next,
                None => return true,
            }
        }
    }
    false
}

/// Characters that end a word, so the character after one starts a new one.
fn is_separator(character: char) -> bool {
    matches!(character, '-' | '_' | ':' | '/' | ' ')
}

/// Whether two characters are the same letter, ignoring case.
fn same(left: char, right: char) -> bool {
    if left.is_ascii() && right.is_ascii() {
        return left.eq_ignore_ascii_case(&right);
    }
    left == right || left.to_lowercase().eq(right.to_lowercase())
}
