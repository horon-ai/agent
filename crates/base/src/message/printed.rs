//! Captured command output as a terminal would have left it.

use super::strip_ansi_escape_sequences;

/// Up to this many texts on one line are all kept, each on a line of its own.
const KEPT_REWRITES: usize = 3;

/// Less binary data than this stays: a few odd bytes may be what was asked for.
const MIN_BINARY_BYTES: usize = 1000;

/// What `text` leaves on a screen: no escape sequences, backspaces applied, and
/// a line that a progress bar redraws with `\r` shown once, in its last state.
///
/// A file with old `\r` line ends looks like such a line, so what was left out
/// is counted in the line instead of disappearing without a word.
pub fn printed_text(text: String) -> String {
    let text = without_binary(text);
    if !text
        .chars()
        .any(|ch| matches!(ch, '\r' | '\u{8}' | '\u{1b}' | '\u{80}'..='\u{9f}'))
    {
        return text;
    }
    // "Cursor to column 1" is the other way to start a line over.
    let text = ["\u{1b}[1G", "\u{1b}[0G", "\u{1b}[G"]
        .iter()
        .fold(text, |text, home| text.replace(home, "\r"));
    let clean = strip_ansi_escape_sequences(&text);
    let mut out = String::with_capacity(clean.len());
    for (index, line) in clean.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        push_line(&mut out, line);
    }
    out
}

/// `text` with the stretch that is a printed binary file replaced by a note.
///
/// Bytes that are no text cost several tokens each and say nothing. Text in
/// another encoding stays: it has undecodable bytes but no control characters.
fn without_binary(text: String) -> String {
    if !text.contains('\u{fffd}') {
        return text;
    }
    let is_binary = |line: &str| {
        line.contains('\u{fffd}')
            && line.contains(|ch| matches!(ch, '\0'..='\u{6}' | '\u{e}'..='\u{1a}' | '\u{1c}'..='\u{1f}'))
    };
    let (mut start, mut end, mut binary, mut offset) = (None, 0, 0, 0);
    for line in text.split_inclusive('\n') {
        if is_binary(line) {
            start.get_or_insert(offset);
            binary += line.len();
            end = offset + line.trim_end_matches('\n').len();
        }
        offset += line.len();
    }
    match start {
        Some(start) if binary >= MIN_BINARY_BYTES && binary * 2 >= end - start => format!(
            "{}[horon: binary data left out, about {} characters]{}",
            &text[..start],
            text[start..end].chars().count(),
            &text[end..]
        ),
        _ => text,
    }
}

fn push_line(out: &mut String, line: &str) {
    if !line.contains(['\r', '\u{8}']) {
        out.push_str(line);
        return;
    }
    let mut shown: Vec<String> = line.split('\r').map(backspaced).collect();
    let last = shown.last().cloned();
    shown.retain(|text| !text.trim().is_empty());
    shown.dedup();
    match shown.as_slice() {
        // Only blanks: nothing was overwritten that anyone could have read.
        [] => out.extend(last),
        texts if texts.len() <= KEPT_REWRITES => out.push_str(&texts.join("\n")),
        [left_out @ .., text] => {
            out.push_str(text);
            out.push_str(&format!(
                " [horon: {} earlier texts of this line, each overwritten with \\r, left out]",
                left_out.len()
            ));
        }
    }
}

/// A backspace moves the cursor back; the next character replaces what is there.
fn backspaced(text: &str) -> String {
    if !text.contains('\u{8}') {
        return text.to_string();
    }
    let mut cells: Vec<char> = Vec::new();
    let mut cursor = 0usize;
    for ch in text.chars() {
        if ch == '\u{8}' {
            cursor = cursor.saturating_sub(1);
            continue;
        }
        match cells.get_mut(cursor) {
            Some(cell) => *cell = ch,
            None => cells.push(ch),
        }
        cursor += 1;
    }
    cells.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn printed(text: &str) -> String {
        printed_text(text.to_string())
    }

    #[test]
    fn a_progress_bar_is_shown_once_and_counted() {
        let bar: String = (1..=300).map(|n| format!("\r\u{1b}[Kprogress {n}%")).collect();
        assert_eq!(
            printed(&format!("start\n{bar}\ndone\n")),
            "start\nprogress 300% [horon: 299 earlier texts of this line, each overwritten with \\r, left out]\ndone\n"
        );
        let npm: String = (1..=9).map(|n| format!("\u{1b}[1G\u{1b}[0Kstep {n}")).collect();
        assert!(printed(&npm).starts_with("step 9 [horon: 8 "));
    }

    #[test]
    fn a_line_rewritten_once_or_twice_keeps_every_text() {
        assert_eq!(printed("Compiling...\rCompiled\n"), "Compiling...\nCompiled\n");
        assert_eq!(printed("waiting\r       \rready\n"), "waiting\nready\n");
    }

    #[test]
    fn a_printed_binary_file_becomes_a_note() {
        let bytes: Vec<u8> = (0..20_000u32)
            .map(|n| (n.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();
        let shown = printed(&format!("before\n{}\nafter\n", String::from_utf8_lossy(&bytes)));
        assert!(
            shown.starts_with("before\n") && shown.ends_with("]\nafter\n"),
            "{shown}"
        );
        assert!(
            shown.contains("[horon: binary data left out") && shown.len() < 2_000,
            "{}",
            shown.len()
        );

        let old_korean = String::from_utf8_lossy(&[0xb0, 0xa1, 0xb3, 0xaa, b'\n']).repeat(1_000);
        assert_eq!(printed(&old_korean), old_korean);
        let few = "a\0\u{fffd}b\n";
        assert_eq!(printed(few), few);
        let zero_ended = "one.txt\0two.txt\0".repeat(500);
        assert_eq!(printed(&zero_ended), zero_ended);
    }

    #[test]
    fn windows_line_ends_colors_and_backspaces_leave_the_text() {
        assert_eq!(printed("one\r\ntwo\r\n\r\n"), "one\ntwo\n\n");
        assert_eq!(printed("\u{1b}[32m통과\u{1b}[0m 3\n"), "통과 3\n");
        assert_eq!(printed("N\u{8}NA\u{8}AM\u{8}ME\u{8}E"), "NAME");
        assert_eq!(printed("50%\u{8}\u{8}\u{8}60%\u{8}"), "60%");
        assert_eq!(printed("  plain\ttext \n"), "  plain\ttext \n");
    }
}
