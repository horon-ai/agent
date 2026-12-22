//! Typed decoding of resolved payloads, without changing their sealed envelopes.
use crate::*;
use serde::de::DeserializeOwned;
use serde_json::Value;

#[derive(Debug)]
pub(crate) enum Payload {
    Created(SessionCreatedPayload),
    Appended(MessageAppendedPayload),
    Revised(MessageRevisedPayload),
    Metadata(MetadataChangedPayload),
    Compacted(CompactedPayload),
    Blocked(CompactionBlockedPayload),
    Archive(ArchiveChangedPayload),
    Auxiliary(AuxiliaryRecordedPayload),
    Unknown,
}

pub(crate) fn decode<T: DeserializeOwned>(value: &Value) -> Result<T, StoreError> {
    T::deserialize(value).map_err(|error| StoreError::invalid_request(StoreErrorCode::InvalidRecord, error.to_string()))
}

impl Payload {
    pub(crate) fn parse(event: &EventEnvelope, value: &Value) -> Result<Self, StoreError> {
        Ok(match event.kind.known() {
            None => Self::Unknown,
            Some(KnownEventKind::SessionCreated) => {
                let created: SessionCreatedPayload = decode(value)?;
                check_metadata(&created.metadata)?;
                Self::Created(created)
            }
            Some(KnownEventKind::MetadataChanged) => {
                let changed: MetadataChangedPayload = decode(value)?;
                check_metadata(&changed.metadata)?;
                Self::Metadata(changed)
            }
            Some(KnownEventKind::MessageAppended) => Self::Appended(decode(value)?),
            Some(KnownEventKind::MessageRevised) => Self::Revised(decode(value)?),
            Some(KnownEventKind::Compacted) => Self::Compacted(decode(value)?),
            Some(KnownEventKind::CompactionBlocked) => Self::Blocked(decode(value)?),
            Some(KnownEventKind::ArchiveChanged) => Self::Archive(decode(value)?),
            Some(KnownEventKind::AuxiliaryRecorded) => Self::Auxiliary(decode(value)?),
        })
    }
}

/// Legacy builds wrote metadata this build no longer interprets (for example
/// canary-only session flags). It deserializes into `legacy_extensions` and is
/// preserved inert, so only keys that belong to another event kind are refused.
pub(crate) fn check_metadata(metadata: &SessionMetadata) -> Result<(), StoreError> {
    match metadata
        .legacy_extensions
        .keys()
        .find(|key| is_reserved_metadata_key(key))
    {
        Some(key) => Err(StoreError::invalid_request(
            StoreErrorCode::InvalidRecord,
            format!("metadata key {key} belongs to another event kind"),
        )),
        None => Ok(()),
    }
}

fn is_reserved_metadata_key(key: &str) -> bool {
    matches!(
        key,
        "messages"
            | "compaction"
            | "env_snapshots"
            | "memory_injections"
            | "replay_events"
            | "provider_messages_cache"
            | "provider_message_prefix_hashes_cache"
            | "provider_messages_cache_len"
            | "provider_messages_cache_mode"
            | "memory_profile_cache"
            | "memory_profile_dirty"
            | "persist_state"
    )
}
