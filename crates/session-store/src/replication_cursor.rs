//! Self-checking fixed-closure continuations, never local log offsets.
use crate::replication_codec::{decode, encode};
use crate::*;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Position {
    version: u32,
    session_id: SessionId,
    heads: Vec<EventId>,
    closure_digest: String,
    index: usize,
    purpose: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    position: Position,
    checksum: String,
}

pub(crate) fn invalid() -> StoreError {
    StoreError::invalid_request(StoreErrorCode::InvalidCursor, "invalid replica cursor")
}

pub(crate) fn make(
    id: &SessionId,
    heads: &[EventId],
    digest: &str,
    index: usize,
    purpose: &str,
) -> Result<String, StoreError> {
    let position = Position {
        version: 1,
        session_id: id.clone(),
        heads: heads.to_vec(),
        closure_digest: digest.into(),
        index,
        purpose: purpose.into(),
    };
    let checksum = sha256_hex(&serde_json::to_vec(&position).map_err(|_| invalid())?);
    Ok(encode(
        &serde_json::to_vec(&Cursor { position, checksum }).map_err(|_| invalid())?,
        true,
    ))
}

pub(crate) fn check(
    token: &str,
    id: &SessionId,
    heads: &[EventId],
    digest: &str,
    len: usize,
    purpose: &str,
) -> Result<usize, StoreError> {
    let bytes = decode(token, true, 32 * 1024).map_err(|_| invalid())?;
    let cursor: Cursor = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let position = &cursor.position;
    if position.version != 1
        || position.session_id != *id
        || position.heads != heads
        || position.closure_digest != digest
        || position.index > len
        || position.purpose != purpose
        || cursor.checksum != sha256_hex(&serde_json::to_vec(position).map_err(|_| invalid())?)
    {
        return Err(invalid());
    }
    Ok(position.index)
}
