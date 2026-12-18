//! The hashline codec: a short content anchor per line and the rendered line
//! format that carries it.
//!
//! A tag is the first two bytes of the line's SHA-256, written as four
//! lowercase hex characters. Sixteen bits is not a cryptographic commitment; it
//! is a cheap way for the model to name a line it read, and the caller must
//! still reject an anchor whose tag no longer matches.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Two-byte line anchor rendered as four lowercase hex characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Tag([u8; 2]);

impl Tag {
    /// Parse four hexadecimal ASCII characters into a two-byte [`Tag`].
    pub fn parse_hex(s: &str) -> Option<Self> {
        let [h0, l0, h1, l1] = s.as_bytes() else {
            return None;
        };
        let nibble = |byte: u8| -> Option<u8> {
            match byte {
                b'0'..=b'9' => Some(byte - b'0'),
                b'a'..=b'f' => Some(byte - b'a' + 10),
                b'A'..=b'F' => Some(byte - b'A' + 10),
                _ => None,
            }
        };
        Some(Self([
            (nibble(*h0)? << 4) | nibble(*l0)?,
            (nibble(*h1)? << 4) | nibble(*l1)?,
        ]))
    }
}

impl std::fmt::Display for Tag {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{:02x}{:02x}", self.0[0], self.0[1])
    }
}

/// Tag the exact bytes of one line.
///
/// The caller decides what counts as the line: this function hashes the slice
/// it is given and never strips a terminator.
pub fn tag_for(line_bytes: &[u8]) -> Tag {
    let digest = Sha256::digest(line_bytes);
    Tag([digest[0], digest[1]])
}

/// Render one anchored line as `{n:>5}#{tag}:{text}`.
pub fn format_line(n: usize, tag: Tag, text: &str) -> String {
    format!("{n:>5}#{tag}:{text}")
}
