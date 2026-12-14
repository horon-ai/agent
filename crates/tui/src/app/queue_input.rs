//! The `=>` / `->` shorthand that queues a draft as follow-ups.
//!
//! A draft that starts with one of the two prefixes is not steered into the
//! running turn: its body waits for the turn to end, like a message sent with
//! `app.follow_up`. A body written as a sequential list (`1.` `2.`, `a)` `b)`,
//! `i.` `ii.`) becomes one follow-up per item, so several can be queued in one
//! send. The rules are oh-my-pi's (`modes/view-model/prompt/queue-input.ts`):
//! the same prefixes, the same list markers, and the same refusal to split a
//! list whose markers do not count up by one, which keeps a numbered paragraph
//! that merely starts with `1.` in one piece.

/// The prefixes that mark a draft as follow-ups, in the order they are tried.
const QUEUE_PREFIXES: [&str; 2] = ["->", "=>"];

/// The body of a `=>` / `->` draft, trimmed; `None` when the draft has no prefix.
///
/// A bare prefix yields an empty body, which queues nothing.
pub(crate) fn parse_queue_shorthand(text: &str) -> Option<&str> {
    QUEUE_PREFIXES
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))
        .map(str::trim)
}

/// Split a follow-up body into the messages it queues, in order.
///
/// A sequential numbered, alphabetic or Roman-numeral list gives one message
/// per item; anything else is one message. An empty body queues nothing.
pub(crate) fn split_queued_messages(text: &str) -> Vec<String> {
    let source = text.trim();
    split_ranges(source)
        .into_iter()
        .map(|(from, to)| source[from..to].to_string())
        .collect()
}

/// Write messages as the shorthand that reads back as the same messages.
///
/// One message is `=> text`; several are a numbered list under a bare `=>`,
/// with each continuation line indented under its marker.
pub(crate) fn format_queue_shorthand(messages: &[String]) -> String {
    if let [only] = messages {
        return format!("=> {only}");
    }
    let mut text = String::from("=>");
    for (index, message) in messages.iter().enumerate() {
        text.push('\n');
        text.push_str(&format!("{}. {}", index + 1, message.replace('\n', "\n   ")));
    }
    text
}

/// One list item: where its line is, its indent, marker and punctuation, and
/// the text after the marker on that line.
struct Item<'a> {
    line: usize,
    /// Byte offset of the item's line in the list source.
    offset: usize,
    indent: &'a str,
    marker: &'a str,
    punctuation: char,
    content: &'a str,
}

/// The item a line opens: optional spaces or tabs, a run of ASCII digits or of
/// ASCII letters, then `.` or `)` followed by a space, a tab or the line end.
fn parse_item(line: &str, index: usize, offset: usize) -> Option<Item<'_>> {
    let indent_len = line.len() - line.trim_start_matches([' ', '\t']).len();
    let rest = &line[indent_len..];
    let first = rest.chars().next()?;
    let marker_len = if first.is_ascii_digit() {
        rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len())
    } else if first.is_ascii_alphabetic() {
        rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len())
    } else {
        return None;
    };
    let after = &rest[marker_len..];
    let punctuation = after.chars().next().filter(|c| matches!(c, '.' | ')'))?;
    let tail = &after[1..];
    if !(tail.is_empty() || tail.starts_with([' ', '\t'])) {
        return None;
    }
    Some(Item {
        line: index,
        offset,
        indent: &line[..indent_len],
        marker: &rest[..marker_len],
        punctuation,
        content: tail.trim_start(),
    })
}

fn decode_decimal(marker: &str) -> Option<u64> {
    if marker.is_empty() || !marker.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    // Checked, so a marker too long for a number is no number rather than a
    // wrapped one.
    marker.bytes().try_fold(0u64, |value, byte| {
        value.checked_mul(10)?.checked_add(u64::from(byte - b'0'))
    })
}

/// The value of a canonical Roman numeral (`I` to `MMMCMXCIX`), any case.
///
/// The numeral is decoded and written back; only a numeral that reads back the
/// same is canonical, so `IIII` or `VX` are not numbers here.
fn decode_roman(marker: &str) -> Option<u64> {
    fn value(symbol: char) -> Option<u64> {
        Some(match symbol {
            'I' => 1,
            'V' => 5,
            'X' => 10,
            'L' => 50,
            'C' => 100,
            'D' => 500,
            'M' => 1000,
            _ => return None,
        })
    }
    let upper = marker.to_ascii_uppercase();
    let symbols: Vec<u64> = upper.chars().map(value).collect::<Option<_>>()?;
    if symbols.is_empty() {
        return None;
    }
    // A smaller symbol before a larger one is one subtractive pair (`IV`, `CM`);
    // for a canonical numeral that reading is its value, and anything else is
    // caught by the write-back below.
    let mut total: u64 = 0;
    let mut index = 0;
    while let Some(&current) = symbols.get(index) {
        match symbols.get(index + 1) {
            Some(&next) if current < next => {
                total = total.saturating_add(next - current);
                index += 2;
            }
            _ => {
                total = total.saturating_add(current);
                index += 1;
            }
        }
    }
    if !(1..=3999).contains(&total) {
        return None;
    }
    (encode_roman(total) == upper).then_some(total)
}

fn encode_roman(mut value: u64) -> String {
    const TABLE: [(u64, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut text = String::new();
    for (step, symbol) in TABLE {
        while value >= step {
            text.push_str(symbol);
            value -= step;
        }
    }
    text
}

/// Bijective base 26: `a` is 1, `z` 26, `aa` 27.
fn decode_alpha(marker: &str) -> Option<u64> {
    if marker.is_empty() || !marker.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return None;
    }
    marker.bytes().try_fold(0u64, |value, byte| {
        value
            .checked_mul(26)?
            .checked_add(u64::from(byte.to_ascii_uppercase() - b'A' + 1))
    })
}

fn is_sequential(markers: &[&str], decode: fn(&str) -> Option<u64>) -> bool {
    let Some(mut previous) = markers.first().and_then(|marker| decode(marker)) else {
        return false;
    };
    for marker in &markers[1..] {
        match decode(marker) {
            Some(current) if previous.checked_add(1) == Some(current) => previous = current,
            _ => return false,
        }
    }
    true
}

/// Whether the markers count up by one: all decimal, or all of one letter case
/// read as Roman numerals or as letters.
fn is_enumerated_sequence(items: &[Item<'_>]) -> bool {
    let markers: Vec<&str> = items.iter().map(|item| item.marker).collect();
    if markers
        .iter()
        .all(|marker| marker.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return is_sequential(&markers, decode_decimal);
    }
    let all_upper = markers.iter().all(|marker| *marker == marker.to_ascii_uppercase());
    let all_lower = markers.iter().all(|marker| *marker == marker.to_ascii_lowercase());
    if !all_upper && !all_lower {
        return false;
    }
    is_sequential(&markers, decode_roman) || is_sequential(&markers, decode_alpha)
}

/// The lines of the trimmed body and its items, when it is a sequential list
/// of at least two items sharing the first item's indent and punctuation.
fn parse_list(source: &str) -> Option<(Vec<&str>, Vec<Item<'_>>)> {
    if source.is_empty() {
        return None;
    }
    let mut lines = Vec::new();
    let mut offsets = Vec::new();
    let mut offset = 0;
    for piece in source.split('\n') {
        lines.push(piece.strip_suffix('\r').unwrap_or(piece));
        offsets.push(offset);
        offset += piece.len() + 1;
    }
    let first = parse_item(lines[0], 0, 0)?;
    let indent = first.indent;
    let punctuation = first.punctuation;
    let mut items = vec![first];
    for index in 1..lines.len() {
        if let Some(item) = parse_item(lines[index], index, offsets[index])
            && item.indent == indent
        {
            items.push(item);
        }
    }
    if items.len() < 2 || items.iter().any(|item| item.punctuation != punctuation) || !is_enumerated_sequence(&items) {
        return None;
    }
    Some((lines, items))
}

/// The `[from, to)` byte ranges of the messages in a trimmed body.
fn split_ranges(source: &str) -> Vec<(usize, usize)> {
    if source.is_empty() {
        return Vec::new();
    }
    let Some((lines, items)) = parse_list(source) else {
        return vec![(0, source.len())];
    };
    let mut ranges: Vec<(usize, usize)> = items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let from = item.offset + lines[item.line].len() - item.content.len();
            let end = items.get(index + 1).map_or(source.len(), |next| next.offset);
            let body = &source[from..end];
            (
                from + body.len() - body.trim_start().len(),
                from + body.trim_end().len(),
            )
        })
        .collect();
    while ranges.last().is_some_and(|(from, to)| from >= to) {
        ranges.pop();
    }
    if !ranges.is_empty() && ranges.iter().all(|(from, to)| from < to) {
        ranges
    } else {
        vec![(0, source.len())]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str) -> Vec<String> {
        split_queued_messages(parse_queue_shorthand(text).expect("a queue draft"))
    }

    #[test]
    fn plain_text_is_no_queue_draft() {
        assert_eq!(parse_queue_shorthand("fix the build"), None);
        assert_eq!(parse_queue_shorthand(" => indented"), None);
    }

    #[test]
    fn either_prefix_queues_its_body() {
        assert_eq!(split("=> run the tests"), vec!["run the tests"]);
        assert_eq!(split("-> run the tests"), vec!["run the tests"]);
    }

    #[test]
    fn a_bare_prefix_queues_nothing() {
        assert_eq!(parse_queue_shorthand("=>"), Some(""));
        assert!(split("=>").is_empty());
        assert!(split("->   ").is_empty());
    }

    #[test]
    fn a_numbered_list_queues_each_item() {
        assert_eq!(split("=>\n1. first\n2. second"), vec!["first", "second"]);
        assert_eq!(
            split("=> 1) first\n2) second\n3) third"),
            vec!["first", "second", "third"]
        );
    }

    #[test]
    fn an_item_keeps_its_continuation_lines() {
        assert_eq!(
            split("=>\n1. first line\n   still first\n2. second"),
            vec!["first line\n   still first", "second"]
        );
    }

    #[test]
    fn a_non_sequential_list_stays_one_message() {
        assert_eq!(split("-> 1. a\n3. b"), vec!["1. a\n3. b"]);
        assert_eq!(split("=> 1. only one item"), vec!["1. only one item"]);
        assert_eq!(split("=> 1. a\n2) b"), vec!["1. a\n2) b"], "mixed punctuation");
    }

    #[test]
    fn roman_and_alphabetic_lists_split() {
        assert_eq!(split("=>\ni. a\nii. b\niii. c"), vec!["a", "b", "c"]);
        assert_eq!(split("=>\nIV. a\nV. b"), vec!["a", "b"]);
        assert_eq!(split("=>\na) a\nb) b"), vec!["a", "b"]);
        assert_eq!(split("=>\nc. a\nd. b"), vec!["a", "b"], "c and d count as letters");
    }

    #[test]
    fn mixed_letter_case_stays_one_message() {
        assert_eq!(split("=>\na. a\nB. b"), vec!["a. a\nB. b"]);
    }

    #[test]
    fn a_marker_needs_a_space_after_it() {
        assert_eq!(split("=>\n1.a\n2.b"), vec!["1.a\n2.b"]);
    }

    #[test]
    fn crlf_lines_split_like_lf_lines() {
        assert_eq!(split("=>\r\n1. a\r\n2. b"), vec!["a", "b"]);
    }

    #[test]
    fn non_canonical_roman_numerals_are_not_numbers() {
        assert_eq!(decode_roman("IIII"), None);
        assert_eq!(decode_roman("VX"), None);
        assert_eq!(decode_roman("mcmxcix"), Some(1999));
        assert_eq!(decode_roman("XLIV"), Some(44));
        assert_eq!(decode_roman("MMMM"), None, "past the largest numeral");
    }

    #[test]
    fn markers_too_large_for_a_number_stay_one_message() {
        assert_eq!(decode_decimal("18446744073709551616"), None);
        assert_eq!(
            split("=>\n18446744073709551615. a\n18446744073709551616. b"),
            vec!["18446744073709551615. a\n18446744073709551616. b"]
        );
    }

    #[test]
    fn formatted_messages_read_back_as_the_same_messages() {
        let one = vec!["just this".to_string()];
        assert_eq!(format_queue_shorthand(&one), "=> just this");
        assert_eq!(split(&format_queue_shorthand(&one)), one);

        let several = vec!["first\nwith a second line".to_string(), "second".to_string()];
        let text = format_queue_shorthand(&several);
        assert_eq!(text, "=>\n1. first\n   with a second line\n2. second");
        assert_eq!(split(&text), vec!["first\n   with a second line", "second"]);
    }
}
