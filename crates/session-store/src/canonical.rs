//! Canonical JSON: the one spelling a value is hashed and stored in.
//!
//! Object keys are sorted by UTF-8 byte order at every level, there is no
//! whitespace, and numbers keep serde_json's own representation.
use crate::error::{StoreError, StoreErrorCode};
use crate::schema::sha256_hex;
use serde::Serialize;
use serde_json::Value;

/// Compact canonical JSON: no whitespace, object keys sorted recursively.
pub fn canonical_json(value: &Value) -> Result<String, StoreError> {
    let mut out = Vec::new();
    write_canonical(&mut out, value)?;
    text(out)
}

/// Write [`canonical_json`] without building a sorted copy first. A stored value
/// is sorted already, so the usual record is written straight through.
pub(crate) fn write_canonical(out: &mut Vec<u8>, value: &Value) -> Result<(), StoreError> {
    match value {
        Value::Object(map) => {
            out.push(b'{');
            if map.keys().is_sorted() {
                write_members(out, map.iter())?;
            } else {
                let mut members: Vec<(&String, &Value)> = map.iter().collect();
                members.sort_unstable_by_key(|(key, _)| *key);
                write_members(out, members.into_iter())?;
            }
            out.push(b'}');
        }
        Value::Array(items) => {
            out.push(b'[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(b',');
                }
                write_canonical(out, item)?;
            }
            out.push(b']');
        }
        scalar => write_json(out, scalar)?,
    }
    Ok(())
}

fn write_members<'a>(
    out: &mut Vec<u8>,
    members: impl Iterator<Item = (&'a String, &'a Value)>,
) -> Result<(), StoreError> {
    for (index, (key, value)) in members.enumerate() {
        if index > 0 {
            out.push(b',');
        }
        write_json(out, key)?;
        out.push(b':');
        write_canonical(out, value)?;
    }
    Ok(())
}

/// Append one scalar or string as compact JSON.
pub(crate) fn write_json<T: Serialize + ?Sized>(out: &mut Vec<u8>, value: &T) -> Result<(), StoreError> {
    serde_json::to_writer(out, value)
        .map_err(|err| StoreError::internal(StoreErrorCode::Internal, format!("cannot encode canonical json: {err}")))
}

pub(crate) fn text(bytes: Vec<u8>) -> Result<String, StoreError> {
    String::from_utf8(bytes)
        .map_err(|err| StoreError::internal(StoreErrorCode::Internal, format!("canonical json is not text: {err}")))
}

/// Canonical digest of a set of JSON parts, used for source and settings digests.
pub fn canonical_digest_of_values(parts: &[Value]) -> Result<String, StoreError> {
    let mut out = vec![b'['];
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        write_canonical(&mut out, part)?;
    }
    out.push(b']');
    Ok(sha256_hex(&out))
}
