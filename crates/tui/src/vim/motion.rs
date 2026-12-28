//! Where a motion goes and what a text object covers.
//!
//! Everything here reads the draft as characters and answers with positions in
//! it. The editor turns a position into one the caret can stand on.

use super::parse::Object;

/// Where a motion ends, and how much an operator takes with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Reach {
    pub to: usize,
    pub kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// Up to the later end, without the character there.
    Exclusive,
    Inclusive,
    /// The whole lines of both ends.
    Lines,
}

pub(super) fn exclusive(to: usize) -> Reach {
    Reach {
        to,
        kind: Kind::Exclusive,
    }
}

pub(super) fn inclusive(to: usize) -> Reach {
    Reach {
        to,
        kind: Kind::Inclusive,
    }
}

pub(super) fn line_start(text: &[char], at: usize) -> usize {
    text[..at]
        .iter()
        .rposition(|c| *c == '\n')
        .map_or(0, |newline| newline + 1)
}

/// The position of the line break that ends the line, or the end of the text.
pub(super) fn line_end(text: &[char], at: usize) -> usize {
    text[at..]
        .iter()
        .position(|c| *c == '\n')
        .map_or(text.len(), |newline| at + newline)
}

/// The first character of a line that is not blank, or the end of the line.
pub(super) fn first_text(text: &[char], at: usize) -> usize {
    let end = line_end(text, at);
    (line_start(text, at)..end)
        .find(|index| !text[*index].is_whitespace())
        .unwrap_or(end)
}

/// Which characters make a word together: 0 is blank and 1 is punctuation.
///
/// The scripts of East Asia are kinds of their own, as in Vim, so a Latin word
/// ends where Hangul begins. An attachment is one character of the draft and a
/// word by itself.
fn class(c: char, big: bool) -> u8 {
    if c.is_whitespace() {
        return 0;
    }
    if big {
        return 1;
    }
    match c {
        _ if crate::anchor::decode(c).is_some() => 8,
        '\u{3040}'..='\u{309f}' => 3,
        '\u{30a0}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' => 4,
        '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}' => 5,
        '\u{1100}'..='\u{11ff}' | '\u{3130}'..='\u{318f}' | '\u{ac00}'..='\u{d7ff}' => 6,
        // The joiners inside one drawn character, such as a family emoji.
        '\u{200c}' | '\u{200d}' => 2,
        '\u{2000}'..='\u{206f}' | '\u{3000}'..='\u{303f}' | '\u{ff00}'..='\u{ff0f}' => 1,
        // The marks of a script that writes vowels as marks belong to the word.
        _ if c.is_alphanumeric() || c == '_' || c >= '\u{300}' => 2,
        _ => 1,
    }
}

/// Whether the line at `at` is empty. `w` and `b` stop there as at a word.
fn empty_line(text: &[char], at: usize) -> bool {
    text[at] == '\n' && (at == 0 || text[at - 1] == '\n')
}

pub(super) fn next_word(text: &[char], from: usize, big: bool) -> usize {
    let mut at = from;
    let Some(&first) = text.get(at) else { return at };
    let word = class(first, big);
    while word != 0 && at < text.len() && class(text[at], big) == word {
        at += 1;
    }
    while at < text.len() && text[at].is_whitespace() {
        if at > from && empty_line(text, at) {
            return at;
        }
        at += 1;
    }
    at
}

pub(super) fn previous_word(text: &[char], from: usize, big: bool) -> usize {
    let mut at = from;
    while at > 0 {
        at -= 1;
        if empty_line(text, at) {
            return at;
        }
        let word = class(text[at], big);
        if word != 0 {
            while at > 0 && class(text[at - 1], big) == word {
                at -= 1;
            }
            return at;
        }
    }
    0
}

/// The last character of the word that ends after `from`.
pub(super) fn word_end(text: &[char], from: usize, big: bool) -> usize {
    let mut at = from + 1;
    while at < text.len() && text[at].is_whitespace() {
        at += 1;
    }
    if at >= text.len() {
        return text.len().saturating_sub(1).max(from);
    }
    run_end(text, at, big)
}

/// The last character of the run of one kind that `at` is in.
pub(super) fn run_end(text: &[char], at: usize, big: bool) -> usize {
    let kind = class(text[at], big);
    let run = text[at..].iter().take_while(|c| **c != '\n' && class(**c, big) == kind);
    at + run.count().max(1) - 1
}

fn run_start(text: &[char], at: usize, big: bool) -> usize {
    let kind = class(text[at], big);
    let run = text[..at]
        .iter()
        .rev()
        .take_while(|c| **c != '\n' && class(**c, big) == kind);
    at - run.count()
}

/// The next empty line, past the ones the caret is on.
pub(super) fn next_paragraph(text: &[char], from: usize) -> usize {
    let mut at = from;
    while at < text.len() && empty_line(text, at) {
        at += 1;
    }
    while at < text.len() && !empty_line(text, at) {
        at += 1;
    }
    at
}

pub(super) fn previous_paragraph(text: &[char], from: usize) -> usize {
    let mut at = line_start(text, from);
    while at > 0 && text.get(at).is_some_and(|_| empty_line(text, at)) {
        at -= 1;
    }
    while at > 0 {
        at -= 1;
        if empty_line(text, at) {
            return at;
        }
    }
    0
}

/// The `count`th `target` on the caret's line for `f`, `F`, `t` or `T`.
///
/// `again` repeats a search: a `t` that stands before its target would find the
/// same one, so the repeat looks past it.
pub(super) fn find(text: &[char], from: usize, key: char, target: char, count: usize, again: bool) -> Option<Reach> {
    let (start, end) = (line_start(text, from), line_end(text, from));
    let skip = usize::from(again && matches!(key, 't' | 'T'));
    let hit = |index: &usize| text[*index] == target;
    if matches!(key, 'f' | 't') {
        let mut hits = (from + 1..end).filter(hit);
        let mut at = hits.next()?;
        if skip == 1 && at == from + 1 {
            at = hits.next()?;
        }
        for _ in 1..count {
            at = hits.next()?;
        }
        return Some(inclusive(if key == 't' { at - 1 } else { at }));
    }
    let mut hits = (start..from).rev().filter(hit);
    let mut at = hits.next()?;
    if skip == 1 && at + 1 == from {
        at = hits.next()?;
    }
    for _ in 1..count {
        at = hits.next()?;
    }
    Some(exclusive(if key == 'T' { at + 1 } else { at }))
}

const PAIRS: [(char, char); 4] = [('(', ')'), ('[', ']'), ('{', '}'), ('<', '>')];

/// The partner of the first bracket at or after the caret on its line.
pub(super) fn partner(text: &[char], from: usize) -> Option<usize> {
    // `<` and `>` stand alone in prose and code too often to pair here.
    let pairs = &PAIRS[..3];
    let bracket = (from..line_end(text, from)).find_map(|at| {
        let pair = pairs
            .iter()
            .find(|(open, close)| text[at] == *open || text[at] == *close)?;
        Some((at, *pair))
    });
    let (at, (open, close)) = bracket?;
    if text[at] == open {
        closing(text, at + 1, open, close)
    } else {
        opening(text, at, open, close)
    }
}

/// The unmatched `close` at or after `from`.
fn closing(text: &[char], from: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for (at, c) in text.iter().enumerate().skip(from) {
        if *c == close {
            if depth == 0 {
                return Some(at);
            }
            depth -= 1;
        } else if *c == open {
            depth += 1;
        }
    }
    None
}

/// The unmatched `open` before `from`.
fn opening(text: &[char], from: usize, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for at in (0..from).rev() {
        if text[at] == open {
            if depth == 0 {
                return Some(at);
            }
            depth -= 1;
        } else if text[at] == close {
            depth += 1;
        }
    }
    None
}

/// The range `start..end` of a text object around `at`, `count` of them wide.
///
/// Brackets count outwards. Outside any, the next pair is meant, as in Vim.
pub(super) fn object(text: &[char], at: usize, object: Object, count: usize) -> Option<(usize, usize)> {
    match object.kind {
        'w' | 'W' => Some(word_object(text, at, object, count)),
        quote @ ('"' | '\'' | '`') => quoted(text, at, quote, object.around),
        kind => {
            let (open, close) = PAIRS.into_iter().find(|pair| pair.0 == kind)?;
            let mut start = if text.get(at) == Some(&open) {
                at
            } else {
                opening(text, at, open, close).or_else(|| (at..text.len()).find(|index| text[*index] == open))?
            };
            for _ in 1..count {
                start = opening(text, start, open, close)?;
            }
            let end = closing(text, start + 1, open, close)?;
            Some(if object.around {
                (start, end + 1)
            } else {
                inside(text, start + 1, end, kind == '{')
            })
        }
    }
}

/// What the brackets around `start..end` hold, without the breaks that put
/// them on lines of their own, so `ci{` leaves both where they are.
fn inside(text: &[char], start: usize, end: usize, indented: bool) -> (usize, usize) {
    let first = start + usize::from(text.get(start) == Some(&'\n'));
    let line = line_start(text, end);
    let alone = line == end || (indented && first_text(text, line) == end);
    let last = if alone && line > first { line } else { end };
    if first < last { (first, last) } else { (start, end) }
}

/// The object that makes the selection `start..end` larger, for a text object
/// typed again. Words go on after the selection, brackets around it.
pub(super) fn wider(text: &[char], start: usize, end: usize, object: Object, count: usize) -> Option<(usize, usize)> {
    match object.kind {
        'w' | 'W' if end < line_end(text, end) => Some((start, word_object(text, end, object, count).1)),
        'w' | 'W' | '"' | '\'' | '`' => None,
        _ => (count..=text.len())
            .map_while(|count| self::object(text, start, object, count))
            .find(|(from, to)| *from <= start && end <= *to && (*from, *to) != (start, end)),
    }
}

fn word_object(text: &[char], at: usize, Object { around, kind }: Object, count: usize) -> (usize, usize) {
    let big = kind == 'W';
    let end = line_end(text, at);
    if at >= end {
        return (at, at);
    }
    let blank = |index: usize| text[index].is_whitespace();
    let start = run_start(text, at, big);
    // `iw` takes a word or the blanks between two, `aw` a word with the blanks
    // after it, or the blanks the caret is on with the word after them.
    let blanks_first = blank(at);
    let mut last = start;
    for _ in 0..count {
        if last < end && (!around || blank(last) == blanks_first) {
            last = run_end(text, last, big) + 1;
        }
        if around && last < end && blank(last) != blanks_first {
            last = run_end(text, last, big) + 1;
        }
    }
    if around && !blanks_first && !blank(last - 1) {
        return (blanks_before(text, start), last);
    }
    (start, last)
}

/// Where the blanks right before `at` begin on its line.
fn blanks_before(text: &[char], at: usize) -> usize {
    let line = &text[line_start(text, at)..at];
    at - line.iter().rev().take_while(|c| c.is_whitespace()).count()
}

/// The quoted text of the caret's line that holds it, or the next one.
fn quoted(text: &[char], at: usize, quote: char, around: bool) -> Option<(usize, usize)> {
    let end = line_end(text, at);
    let mut open = None;
    let mut index = line_start(text, at);
    while index < end {
        match (text[index], open) {
            ('\\', _) => index += 1,
            (c, None) if c == quote => open = Some(index),
            (c, Some(start)) if c == quote => {
                if at <= index {
                    if !around {
                        return Some((start + 1, index));
                    }
                    let blanks = text[index + 1..end].iter().take_while(|c| c.is_whitespace()).count();
                    // Without blanks after it the ones before it go.
                    let start = if blanks == 0 { blanks_before(text, start) } else { start };
                    return Some((start, index + 1 + blanks));
                }
                open = None;
            }
            _ => {}
        }
        index += 1;
    }
    None
}
