//! The characters that stand for attachments inside a draft.
//!
//! An attachment is one character of the draft, taken from plane 16, the last
//! private-use plane Unicode leaves to applications: the image the client
//! stored as `id` is `U+100000 + id`, a text attachment `U+108000 + id`. Plane
//! 15 is left alone because icon fonts such as Nerd Fonts draw their glyphs
//! there, and a user may type or paste those. Being one character makes it one
//! cursor stop wherever it was put: an arrow key crosses it, `backspace` and
//! `delete` take it whole, and the queue, the history and a refused send carry
//! it inside the string with the words around it.
//!
//! It is drawn as a chip: the preset's image icon and `#N` for an image, its
//! file icon and `#N` for a text attachment, measured as those cells. `N` counts the attachments of
//! that kind in one text in the order they were added, from 1, so the number
//! on a chip, on its card above the draft and in the `[Image #N]` marker a send
//! writes in its place are the same number.

use std::borrow::Cow;

use ratatui::style::Color;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::theme::{Symbols, Theme};

/// What an anchor stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A picture sent to the model as an image block.
    Image,
    /// Pasted text, sent as itself in the anchor's place.
    Text,
}

/// The character before the first image anchor; the anchor of image `id` is
/// this plus `id`.
const IMAGE_PLANE: u32 = 0x10_0000;
/// The character before the first text anchor, half way up plane 16.
const TEXT_PLANE: u32 = 0x10_8000;
/// The highest id a kind holds: the text range stops short of the plane's last
/// two code points, which are noncharacters.
pub const LAST_ID: u32 = 0x7FFD;
/// Every code point of plane 16, ours or not.
const PRIVATE_PLANES: std::ops::RangeInclusive<char> = '\u{100000}'..='\u{10FFFF}';

/// The anchor for attachment `id` of `kind`, or `None` past [`LAST_ID`].
pub fn char_for(kind: Kind, id: u32) -> Option<char> {
    if id == 0 || id > LAST_ID {
        return None;
    }
    let plane = match kind {
        Kind::Image => IMAGE_PLANE,
        Kind::Text => TEXT_PLANE,
    };
    char::from_u32(plane + id)
}

/// The kind and id an anchor stands for, or `None` for any other character.
pub fn decode(character: char) -> Option<(Kind, u32)> {
    let code = u32::from(character);
    let (kind, id) = if code > TEXT_PLANE {
        (Kind::Text, code - TEXT_PLANE)
    } else if code > IMAGE_PLANE {
        (Kind::Image, code - IMAGE_PLANE)
    } else {
        return None;
    };
    (id <= LAST_ID).then_some((kind, id))
}

/// `text` without any character of plane 16.
///
/// Text from outside the client (a paste, a key, the external editor) passes
/// through this before it reaches the draft, so only an attachment the client
/// stored can ever be an anchor.
pub fn strip(text: &str) -> Cow<'_, str> {
    if !text.chars().any(|character| PRIVATE_PLANES.contains(&character)) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        text.chars()
            .filter(|character| !PRIVATE_PLANES.contains(character))
            .collect(),
    )
}

/// Whether `character` belongs to the plane anchors come from: a key that
/// types one is ignored, so only the client makes anchors.
pub fn is_reserved(character: char) -> bool {
    PRIVATE_PLANES.contains(&character)
}

/// The number of the `[Image #N]` marker whose `N` starts `after`, and the
/// bytes its digits and closing `]` take; `None` when `after` does not finish
/// a marker or the number does not fit.
pub fn marker_number(after: &str) -> Option<(usize, usize)> {
    let digits = after.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || !after[digits..].starts_with(']') {
        return None;
    }
    let number = after.as_bytes()[..digits].iter().try_fold(0usize, |number, digit| {
        number.checked_mul(10)?.checked_add(usize::from(digit - b'0'))
    })?;
    Some((number, digits + 1))
}

/// Whether `text` holds an anchor.
pub fn contains(text: &str) -> bool {
    text.chars().any(|character| decode(character).is_some())
}

/// The icon a chip of `kind` starts with in the preset `symbols`.
fn icon(kind: Kind, symbols: &Symbols) -> &'static str {
    match kind {
        Kind::Image => symbols.image,
        Kind::Text => symbols.file,
    }
}

/// The chip an anchor is drawn as: the preset's icon, a space, `#` and the number.
pub fn label_in(kind: Kind, number: usize, symbols: &Symbols) -> String {
    format!("{} #{number}", icon(kind, symbols))
}

/// The cells [`label_in`] takes: the icon, a space, `#` and the digits.
pub fn label_cells_in(kind: Kind, number: usize, symbols: &Symbols) -> usize {
    let digits = number.checked_ilog10().map_or(1, |log| log as usize + 1);
    icon(kind, symbols).width() + 2 + digits
}

/// The chip of the default glyph preset.
///
/// Kept for callers that have no glyph preset at hand; [`label_in`] draws the
/// preset the screen was configured with.
pub fn label(kind: Kind, number: usize) -> String {
    label_in(kind, number, &Symbols::default())
}

/// The cells of [`label`], for callers that have no glyph preset at hand.
pub fn label_cells(number: usize) -> usize {
    label_cells_in(Kind::Image, number, &Symbols::default())
}

/// The colour of chip `number` of `kind` and of its card, taken from the
/// theme's own colours so a theme (and a colour depth) recolours the chips.
/// Neighbouring numbers differ: image 1 takes the last colour, text 1 the third.
pub fn color_in(kind: Kind, number: usize, theme: &Theme) -> Color {
    let palette = [
        theme.core.accent,
        theme.core.success,
        theme.core.warning,
        theme.surface.link,
        theme.surface.code,
        theme.transcript.tool_title,
    ];
    let offset = match kind {
        Kind::Image => palette.len() - 1,
        Kind::Text => 2,
    };
    palette[(number + offset) % palette.len()]
}

/// The chip colour for callers that have no theme at hand: the terminal's own
/// named colours, which every colour depth keeps.
pub fn color(kind: Kind, number: usize) -> Color {
    const NAMED: [Color; 6] = [
        Color::Yellow,
        Color::Cyan,
        Color::Magenta,
        Color::Green,
        Color::LightMagenta,
        Color::LightYellow,
    ];
    let offset = match kind {
        Kind::Image => NAMED.len() - 1,
        Kind::Text => 2,
    };
    NAMED[(number + offset) % NAMED.len()]
}

/// The numbers the anchors of one text carry.
///
/// The ids of each kind, distinct and ascending: an id's place in its list is
/// its number less one. Ids grow as attachments are added, so the first one
/// added is `#1` wherever it sits in the text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Numbers {
    images: Vec<u32>,
    texts: Vec<u32>,
    /// The anchors in the order the text holds them, each once: the order
    /// their cards are drawn in.
    order: Vec<char>,
}

impl Numbers {
    /// The numbers of the anchors among `characters`.
    pub fn of(characters: impl IntoIterator<Item = char>) -> Self {
        let mut numbers = Self::default();
        for character in characters {
            let ids = match decode(character) {
                Some((Kind::Image, id)) => (&mut numbers.images, id),
                Some((Kind::Text, id)) => (&mut numbers.texts, id),
                None => continue,
            };
            if !ids.0.contains(&ids.1) {
                ids.0.push(ids.1);
                numbers.order.push(character);
            }
        }
        for ids in [&mut numbers.images, &mut numbers.texts] {
            ids.sort_unstable();
            ids.dedup();
        }
        numbers
    }

    /// Whether the text held no anchor.
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// The anchors in text order, each once.
    pub fn order(&self) -> &[char] {
        &self.order
    }

    /// The kind and number of `character`, when it is an anchor of the text.
    pub fn number(&self, character: char) -> Option<(Kind, usize)> {
        let (kind, id) = decode(character)?;
        let ids = match kind {
            Kind::Image => &self.images,
            Kind::Text => &self.texts,
        };
        match ids.binary_search(&id) {
            Ok(index) => Some((kind, index + 1)),
            Err(_) => None,
        }
    }

    /// The cells one grapheme cluster takes: an anchor is its chip in the
    /// preset `symbols`, anything else what the terminal gives it.
    pub fn cluster_cells_in(&self, cluster: &str, symbols: &Symbols) -> usize {
        match cluster.chars().next().and_then(|first| self.number(first)) {
            Some((kind, number)) => label_cells_in(kind, number, symbols),
            None => cluster.width(),
        }
    }

    /// The cells `text` takes with its anchors drawn as chips of `symbols`.
    pub fn text_cells_in(&self, text: &str, symbols: &Symbols) -> u16 {
        let cells: usize = text
            .graphemes(true)
            .map(|cluster| self.cluster_cells_in(cluster, symbols))
            .sum();
        u16::try_from(cells).unwrap_or(u16::MAX)
    }

    /// [`Self::cluster_cells_in`] for the default glyph preset.
    pub fn cluster_cells(&self, cluster: &str) -> usize {
        self.cluster_cells_in(cluster, &Symbols::default())
    }

    /// [`Self::text_cells_in`] for the default glyph preset.
    pub fn text_cells(&self, text: &str) -> u16 {
        self.text_cells_in(text, &Symbols::default())
    }
}

/// `text` with each anchor written as its chip, for a one-line preview.
pub fn labels(text: &str) -> Cow<'_, str> {
    replace(text, label)
}

/// `text` as a sent message reads: an image anchor becomes the `[Image #N]`
/// marker the model sees in its place, a text anchor its chip.
///
/// A send resolves text anchors to their content before this is needed, so the
/// chip only appears for a text that never went through a send.
pub fn markers(text: &str) -> Cow<'_, str> {
    replace(text, |kind, number| match kind {
        Kind::Image => format!("[Image #{number}]"),
        Kind::Text => label(kind, number),
    })
}

/// `text` with every anchor replaced by `write(kind, number)`.
fn replace(text: &str, write: impl Fn(Kind, usize) -> String) -> Cow<'_, str> {
    if !contains(text) {
        return Cow::Borrowed(text);
    }
    let numbers = Numbers::of(text.chars());
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match numbers.number(character) {
            Some((kind, number)) => out.push_str(&write(kind, number)),
            None => out.push(character),
        }
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::SymbolPreset;

    #[test]
    fn a_chip_is_drawn_with_the_icon_of_the_glyph_preset() {
        let ascii = SymbolPreset::Ascii.symbols();
        assert_eq!(label_in(Kind::Image, 2, &ascii), "[img] #2");
        assert_eq!(label_in(Kind::Text, 10, &ascii), "[file] #10");
        let unicode = SymbolPreset::Unicode.symbols();
        assert_eq!(label_in(Kind::Image, 1, &unicode), format!("{} #1", unicode.image));
    }

    #[test]
    fn the_cells_a_chip_is_measured_as_match_the_cells_it_is_drawn_in() {
        for preset in [SymbolPreset::Unicode, SymbolPreset::Nerd, SymbolPreset::Ascii] {
            let symbols = preset.symbols();
            for (kind, number) in [(Kind::Image, 3), (Kind::Text, 12), (Kind::Image, 100)] {
                assert_eq!(
                    label_cells_in(kind, number, &symbols),
                    label_in(kind, number, &symbols).width(),
                    "{preset:?} {kind:?} {number}"
                );
            }
        }
        let ascii = SymbolPreset::Ascii.symbols();
        let numbers = Numbers::of([char_for(Kind::Image, 1).unwrap()]);
        assert_eq!(numbers.text_cells_in("a\u{100001}b", &ascii), 2 + 8);
    }

    #[test]
    fn chip_colours_come_from_the_theme_and_neighbours_differ() {
        let theme = Theme::default();
        assert_eq!(color_in(Kind::Text, 4, &theme), theme.core.accent);
        assert_eq!(color_in(Kind::Image, 1, &theme), theme.core.accent);
        assert_eq!(color_in(Kind::Text, 1, &theme), theme.surface.link);
        assert_ne!(color_in(Kind::Image, 1, &theme), color_in(Kind::Image, 2, &theme));
    }

    #[test]
    fn a_sent_image_anchor_still_reads_as_the_numbered_marker() {
        let first = char_for(Kind::Image, 7).unwrap();
        let second = char_for(Kind::Image, 9).unwrap();
        assert_eq!(markers(&format!("{first} and {second}")), "[Image #1] and [Image #2]");
    }
}
