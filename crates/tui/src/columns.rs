//! The columns each character of a text takes on screen.
//!
//! The terminal client draws whole grapheme clusters: `⚠️` is two characters
//! and two columns, although `⚠` alone has one, and a family joined from three
//! people is as wide as one of them. Adding up the width of every character
//! gives another number, and a row broken by that number loses the text that
//! no longer fits on it. So the first character of a cluster carries the width
//! of all of it and the others carry none, which also keeps a cut from falling
//! inside one.

use ratatui::buffer::CellWidth;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthChar;

/// Each character of `text` with the columns it adds.
pub(crate) fn columns(text: &str) -> impl Iterator<Item = (char, usize)> + '_ {
    let joined = has_clusters(text);
    let (single, clusters) = if joined { ("", text) } else { (text, "") };
    single
        .chars()
        .map(|character| (character, character.width().unwrap_or(0)))
        .chain(clusters.graphemes(true).flat_map(|cluster| {
            // The width Ratatui gives the cell it draws the cluster in.
            let width = if cluster.len() > 1 {
                usize::from(cluster.cell_width())
            } else {
                1
            };
            cluster
                .chars()
                .enumerate()
                .map(move |(at, character)| (character, if at == 0 { width } else { 0 }))
        }))
}

/// Whether characters of `text` are drawn together. Finding the clusters costs
/// more than reading the characters, and nearly every line has none.
fn has_clusters(text: &str) -> bool {
    !text.is_ascii()
        && text.chars().any(|character| {
            // Everything that joins or changes the character before it has no
            // width, apart from the letters of a flag and the skin tones.
            (character.width() == Some(0)) || matches!(character, '\u{1f1e6}'..='\u{1f1ff}' | '\u{1f3fb}'..='\u{1f3ff}')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cluster_is_as_wide_as_it_is_drawn_and_its_first_character_carries_it() {
        for (text, widths) in [
            ("a한b", vec![1, 2, 1]),
            ("⚠️!", vec![2, 0, 1]),
            ("e\u{301}x", vec![1, 0, 1]),
            ("🇰🇷", vec![2, 0]),
            ("👩\u{200d}💻.", vec![2, 0, 0, 1]),
            ("👍🏽", vec![2, 0]),
            ("ｶ\u{ff9e}a", vec![2, 0, 1]),
        ] {
            let found: Vec<usize> = columns(text).map(|(_, width)| width).collect();
            assert_eq!(found, widths, "{text:?}");
        }
    }
}
