//! SHA-256 of a source that is read, or extended, instead of held in memory.

use std::io::Read;

use sha2::{Digest, Sha256};

use crate::schema::hex_encode;

/// The read buffer a streamed digest allocates, once, whatever the source length.
///
/// The digest never holds the source in memory, so this constant is the peak
/// temporary buffer of a streamed hash: it does not grow with the input.
pub const HASH_STREAM_BUFFER: usize = 64 * 1024;

/// A digest produced by reading a source instead of holding it in memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamDigest {
    /// Lowercase hex SHA-256, byte-identical to [`crate::sha256_hex`] over the same bytes.
    pub hex: String,
    /// Bytes the reader yielded.
    pub bytes: u64,
}

/// The digest of an append-only source, kept open so appended bytes extend it.
///
/// A log that only grows is read once. Every later digest costs the bytes that
/// were added, and equals the digest of the whole source read again.
#[derive(Clone, Debug, Default)]
pub struct RunningDigest {
    hasher: Sha256,
    bytes: u64,
}

impl RunningDigest {
    /// Digest everything `reader` yields, through one fixed buffer.
    pub fn read(reader: &mut impl Read) -> std::io::Result<Self> {
        let mut digest = Self::default();
        let mut buffer = vec![0u8; HASH_STREAM_BUFFER];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => return Ok(digest),
                Ok(read) => digest.extend(&buffer[..read]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
    }

    /// Continue the digest with the bytes that follow it in the source.
    pub fn extend(&mut self, bytes: &[u8]) {
        self.hasher.update(bytes);
        self.bytes += u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    }

    /// Bytes digested so far.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Lowercase hex SHA-256 of the bytes so far. The digest stays open.
    pub fn hex(&self) -> String {
        hex_encode(&self.hasher.clone().finalize())
    }
}

/// Lowercase hex SHA-256 of everything `reader` yields, through one fixed buffer.
///
/// Identical to [`crate::sha256_hex`] over the concatenated bytes: the hasher sees the
/// same byte sequence, only in [`HASH_STREAM_BUFFER`]-sized pieces. The buffer is
/// the only allocation that depends on the read loop, and it never depends on the
/// source length.
pub fn sha256_hex_stream(reader: &mut impl Read) -> std::io::Result<StreamDigest> {
    let digest = RunningDigest::read(reader)?;
    Ok(StreamDigest {
        hex: digest.hex(),
        bytes: digest.bytes(),
    })
}
