//! Deterministic zero-allocation hashing and JSON byte-counting helpers shared
//! by the request-preparation paths.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{self, Write};

struct HashWriter(DefaultHasher);

impl HashWriter {
    #[inline]
    fn new() -> Self {
        Self(DefaultHasher::new())
    }

    /// Finish with the trailing `0xff` delimiter written by `str::hash` via
    /// `Hasher::write_str`, so streaming UTF-8 JSON bytes into `HashWriter`
    /// yields the exact `u64` of `stable_hash_str(&serde_json::to_string(v))`.
    #[inline]
    fn finish_str_hash(mut self) -> u64 {
        self.0.write_u8(0xff);
        self.0.finish()
    }
}

impl Write for HashWriter {
    #[inline]
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf);
        Ok(buf.len())
    }

    #[inline]
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct LenWriter(usize);

impl Write for LenWriter {
    #[inline]
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    #[inline]
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct HashAndLenWriter {
    hasher: HashWriter,
    len: usize,
}

impl Write for HashAndLenWriter {
    #[inline]
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.hasher.0.write(buf);
        self.len += buf.len();
        Ok(buf.len())
    }

    #[inline]
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct TeeHashWriter<'a> {
    item: &'a mut HashWriter,
    array: &'a mut HashWriter,
}

impl Write for TeeHashWriter<'_> {
    #[inline]
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.item.0.write(buf);
        self.array.0.write(buf);
        Ok(buf.len())
    }

    #[inline]
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn stable_hash_str(value: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

pub(crate) fn stable_json_len<T: serde::Serialize + ?Sized>(value: &T) -> usize {
    let mut writer = LenWriter(0);
    match serde_json::to_writer(&mut writer, value) {
        Ok(()) => writer.0,
        Err(_) => 0,
    }
}

pub(crate) fn stable_hash_and_json_len<T: serde::Serialize + ?Sized>(value: &T) -> (u64, usize) {
    let mut writer = HashAndLenWriter {
        hasher: HashWriter::new(),
        len: 0,
    };
    match serde_json::to_writer(&mut writer, value) {
        Ok(()) => (writer.hasher.finish_str_hash(), writer.len),
        Err(_) => (stable_hash_str(""), 0),
    }
}

/// Stream-hash each message's [`crate::message::CacheRelevantMessage`]
/// projection, the whole projected JSON array, and the raw `messages` JSON byte
/// length in a single zero-DOM, zero-`String` pass.
pub(crate) fn hash_cache_relevant_messages<'a, I>(messages: I, message_count: usize) -> (u64, Vec<u64>, usize, usize)
where
    I: IntoIterator<Item = &'a crate::message::Message>,
{
    let mut hashes = Vec::with_capacity(message_count);
    let mut array_hasher = HashWriter::new();
    array_hasher.0.write(b"[");
    let mut messages_json_chars = 2usize;
    let mut counted = 0usize;
    for message in messages {
        if counted > 0 {
            array_hasher.0.write(b",");
            messages_json_chars += 1;
        }
        let mut item_hasher = HashWriter::new();
        let projected = horon_agent_message_types::CacheRelevantMessage(message);
        match serde_json::to_writer(
            &mut TeeHashWriter {
                item: &mut item_hasher,
                array: &mut array_hasher,
            },
            &projected,
        ) {
            Ok(()) => hashes.push(item_hasher.finish_str_hash()),
            Err(_) => {
                array_hasher.0.write(b"null");
                hashes.push(stable_hash_str("null"));
            }
        }
        messages_json_chars += stable_json_len(message);
        counted += 1;
    }
    array_hasher.0.write(b"]");
    (array_hasher.finish_str_hash(), hashes, messages_json_chars, counted)
}
