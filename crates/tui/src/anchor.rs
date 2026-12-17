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
//! It is drawn as the chip omp draws, `📷 #N` for an image and `📄 #N` for a
//! text attachment, and measured as those cells. `N` counts the attachments of
//! that kind in one text in the order they were added, from 1, so the number
//! on a chip, on its card above the draft and in the `[Image #N]` marker a send
//! writes in its place are the same number.

use std::borrow::Cow;

use ratatui::style::Color;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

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

/// The chip an anchor is drawn as: `📷 #3`.
pub fn label(kind: Kind, number: usize) -> String {
    let icon = match kind {
        Kind::Image => "📷",
        Kind::Text => "📄",
    };
    format!("{icon} #{number}")
}

/// The cells [`label`] takes: the two-cell icon, a space, `#` and the digits.
pub fn label_cells(number: usize) -> usize {
    let digits = number.checked_ilog10().map_or(1, |log| log as usize + 1);
    4 + digits
}

/// omp's chip colours, chosen per kind and number so neighbours differ.
const PALETTE: [Color; 6] = [
    Color::Rgb(0xff, 0xb3, 0x66),
    Color::Rgb(0x7d, 0xcf, 0xff),
    Color::Rgb(0xbd, 0x93, 0xf9),
    Color::Rgb(0x69, 0xdc, 0x9e),
    Color::Rgb(0xff, 0x8d, 0xbc),
    Color::Rgb(0xf0, 0xdf, 0x78),
];

/// The colour of chip `number` of `kind` and of its card: image 1 is orange,
/// text 1 green, as in omp.
pub fn color(kind: Kind, number: usize) -> Color {
    let offset = match kind {
        Kind::Image => PALETTE.len() - 1,
        Kind::Text => 2,
    };
    PALETTE[(number + offset) % PALETTE.len()]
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

    /// The cells one grapheme cluster takes: an anchor is its chip, anything
    /// else what the terminal gives it.
    pub fn cluster_cells(&self, cluster: &str) -> usize {
        match cluster.chars().next().and_then(|first| self.number(first)) {
            Some((_, number)) => label_cells(number),
            None => cluster.width(),
        }
    }

    /// The cells `text` takes with its anchors drawn as chips.
    pub fn text_cells(&self, text: &str) -> u16 {
        let cells: usize = text.graphemes(true).map(|cluster| self.cluster_cells(cluster)).sum();
        u16::try_from(cells).unwrap_or(u16::MAX)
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
#[path = "anchor_tests.rs"]
mod tests;
