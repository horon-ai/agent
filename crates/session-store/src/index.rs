//! Disposable event locations. No original payload is duplicated here.
use crate::cache_io::{ObservedFile, ReadProbe, decode, encode};
use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Location {
    pub id: EventId,
    pub hash: String,
    pub offset: u64,
    pub length: u64,
    pub ordinal: usize,
    pub sparse: bool,
    pub message: bool,
    pub blob: Option<PayloadRef>,
    /// Boxed: most events are not messages, and the row would double in size.
    pub active: Option<Box<ActiveMessage>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct RecordRef {
    pub id: EventId,
    pub hash: String,
    pub offset: u64,
    pub length: u64,
    pub blob: Option<PayloadRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ActiveMessage {
    pub order: usize,
    pub source: RecordRef,
    pub revised: bool,
}

impl Location {
    pub fn reference(&self) -> RecordRef {
        RecordRef {
            id: self.id.clone(),
            hash: self.hash.clone(),
            offset: self.offset,
            length: self.length,
            blob: self.blob.clone(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Index {
    pub rows: Vec<Location>,
    by_id: HashMap<EventId, usize>,
}
impl Index {
    pub fn from_events(events: &[EventEnvelope]) -> Result<Self, StoreError> {
        let mut index = Self {
            rows: Vec::with_capacity(events.len()),
            by_id: HashMap::with_capacity(events.len()),
        };
        for event in events {
            index.push(event)?;
        }
        Ok(index)
    }

    pub fn from_scanned(events: &[EventEnvelope], lengths: &[u64]) -> Result<Self, StoreError> {
        if events.len() != lengths.len() {
            return Self::from_events(events);
        }
        let mut rows = Vec::with_capacity(events.len());
        let mut by_id = HashMap::with_capacity(events.len());
        let mut offset = 0u64;
        for (ordinal, (event, &length)) in events.iter().zip(lengths.iter()).enumerate() {
            if length == 0 {
                return Err(crate::recovery::corrupt("invalid index location"));
            }
            by_id.entry(event.event_id.clone()).or_insert(ordinal);
            rows.push(Location {
                id: event.event_id.clone(),
                hash: event.content_hash.clone(),
                offset,
                length,
                ordinal,
                sparse: ordinal.is_multiple_of(128),
                message: matches!(event.kind.known(), Some(KnownEventKind::MessageAppended)),
                blob: event.payload_ref.clone(),
                active: None,
            });
            offset = offset
                .checked_add(length)
                .ok_or_else(|| crate::recovery::corrupt("index offset overflow"))?;
        }
        Ok(Self { rows, by_id })
    }

    pub fn push(&mut self, event: &EventEnvelope) -> Result<(), StoreError> {
        let ordinal = self.rows.len();
        let offset = self.rows.last().map_or(0, |r| r.offset.saturating_add(r.length));
        let length = u64::try_from(encode_record_line(event)?.len())
            .map_err(|_| crate::recovery::corrupt("index length overflow"))?;
        self.by_id.entry(event.event_id.clone()).or_insert(ordinal);
        self.rows.push(Location {
            id: event.event_id.clone(),
            hash: event.content_hash.clone(),
            offset,
            length,
            ordinal,
            sparse: ordinal.is_multiple_of(128),
            message: matches!(event.kind.known(), Some(KnownEventKind::MessageAppended)),
            blob: event.payload_ref.clone(),
            active: None,
        });
        Ok(())
    }
    pub fn bytes(&self) -> Result<Vec<u8>, StoreError> {
        let mut bytes = Vec::new();
        for row in &self.rows {
            bytes.extend(encode(row)?);
            bytes.push(b'\n');
        }
        Ok(bytes)
    }
    pub fn parse(bytes: &[u8]) -> Result<Self, StoreError> {
        if !bytes.is_empty() && bytes.last() != Some(&b'\n') {
            return Err(crate::recovery::corrupt("truncated index"));
        }
        let mut index = Self::default();
        let mut offset = 0;
        for line in bytes.split_inclusive(|b| *b == b'\n') {
            let row: Location = decode(line)?;
            if row.ordinal != index.rows.len()
                || row.offset != offset
                || row.sparse != row.ordinal.is_multiple_of(128)
                || row.length == 0
            {
                return Err(crate::recovery::corrupt("invalid index location"));
            }
            offset = offset
                .checked_add(row.length)
                .ok_or_else(|| crate::recovery::corrupt("index offset overflow"))?;
            let ordinal = index.rows.len();
            index.by_id.entry(row.id.clone()).or_insert(ordinal);
            index.rows.push(row);
        }
        Ok(index)
    }

    pub fn find(&self, id: &EventId) -> Option<&Location> {
        self.by_id.get(id).and_then(|&idx| self.rows.get(idx))
    }

    pub fn contains(&self, id: &EventId) -> bool {
        self.by_id.contains_key(id)
    }

    pub fn get(&self, id: &EventId) -> Result<&Location, StoreError> {
        self.find(id)
            .ok_or_else(|| crate::recovery::corrupt("indexed event absent"))
    }

    pub fn project(&mut self, graph: &EventGraph, projection: &Projection) -> Result<(), StoreError> {
        let mut revisions = HashMap::new();
        for id in graph.ancestry(projection.head())? {
            if let crate::projection_payload::Payload::Revised(payload) = &graph.payloads[&id] {
                revisions.insert(payload.target_event_id.clone(), id);
            }
        }
        for row in &mut self.rows {
            row.active = None;
        }
        for (order, message) in projection.active_messages().iter().enumerate() {
            let effective = revisions.get(&message.event_id).unwrap_or(&message.event_id);
            let source = self.get(effective)?.reference();
            let &idx = self
                .by_id
                .get(&message.event_id)
                .ok_or_else(|| crate::recovery::corrupt("active append absent"))?;
            let row = self
                .rows
                .get_mut(idx)
                .ok_or_else(|| crate::recovery::corrupt("active append absent"))?;
            row.active = Some(Box::new(ActiveMessage {
                order,
                source,
                revised: effective != &message.event_id,
            }));
        }
        Ok(())
    }

    pub fn activate_append(&mut self, id: &EventId, order: usize) -> Result<(), StoreError> {
        let &idx = self
            .by_id
            .get(id)
            .ok_or_else(|| crate::recovery::corrupt("appended event absent"))?;
        let row = self
            .rows
            .get_mut(idx)
            .ok_or_else(|| crate::recovery::corrupt("appended event absent"))?;
        row.active = Some(Box::new(ActiveMessage {
            order,
            source: row.reference(),
            revised: false,
        }));
        Ok(())
    }
}

pub(crate) fn at(
    source: (&SessionPaths, &SessionId),
    location: &Location,
    probe: &ReadProbe,
) -> Result<EventEnvelope, StoreError> {
    read_record(source, &location.reference(), probe)
}

pub(crate) fn read_record(
    source: (&SessionPaths, &SessionId),
    location: &RecordRef,
    probe: &ReadProbe,
) -> Result<EventEnvelope, StoreError> {
    let mut log = None;
    let mut scratch = Vec::new();
    read_record_with_log(source, location, probe, &mut log, &mut scratch)
}

pub(crate) fn read_record_with_log(
    source: (&SessionPaths, &SessionId),
    location: &RecordRef,
    probe: &ReadProbe,
    log: &mut Option<ObservedFile>,
    scratch: &mut Vec<u8>,
) -> Result<EventEnvelope, StoreError> {
    let (paths, id) = source;
    let file = match log {
        Some(file) => file,
        None => log.insert(probe.file(&paths.events_log(id)?)?),
    };
    file.seek(SeekFrom::Start(location.offset))?;
    scratch.clear();
    let expected = usize::try_from(location.length).unwrap_or(0);
    if scratch.capacity() < expected {
        scratch.reserve(expected - scratch.capacity());
    }
    (&mut *file).take(location.length).read_to_end(scratch)?;
    let event = decode_record_line(scratch)?;
    if event.session_id != *id
        || event.event_id != location.id
        || event.content_hash != location.hash
        || encode_record_line(&event)? != *scratch
    {
        return Err(crate::recovery::corrupt("indexed original mismatch"));
    }
    if let Some(reference) = &event.payload_ref {
        event.hydrate_from_blob(&probe.read(&paths.blob_file(id, &reference.sha256)?)?)?;
    }
    Ok(event)
}
