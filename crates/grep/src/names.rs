//! Letters stored whole or in pieces, which look the same and differ in bytes.
//!
//! macOS programs save names, and lists of names, in pieces (NFD). A model
//! writes whole letters (NFC).

use std::borrow::Cow;
use unicode_normalization::{UnicodeNormalization, is_nfc};

/// `text` with whole letters, the form to compare in.
pub(crate) fn composed(text: &str) -> Cow<'_, str> {
    if text.is_ascii() || is_nfc(text) {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(text.nfc().collect())
    }
}

/// The spellings a search for `text` has to look for: one for most texts.
pub(crate) fn spellings(text: &str) -> Vec<String> {
    let mut spellings = vec![text.to_string()];
    if !text.is_ascii() {
        for other in [text.nfc().collect::<String>(), text.nfd().collect()] {
            if !spellings.contains(&other) {
                spellings.push(other);
            }
        }
    }
    spellings
}
