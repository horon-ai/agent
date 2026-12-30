//! Disposable event locations. No original payload is duplicated here.
//!
//! A session keeps its index for as long as it is open, so a row holds its
//! identity and hash as values and names another row by position.
//! `sparse-index.jsonl` spells all of them out, as [`Row`] does.
use crate::blobs::Disk;
use crate::cache_io::{ObservedFile, ReadProbe, Stamp, decode, encode, extend_derived, publish_derived};
use crate::recovery::corrupt;
use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use uuid::Uuid;

/// An event identity: the bytes of a uuid in canonical spelling, which is how
/// this store writes them, or the text of one that is spelled another way.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Uuid(uuid::Bytes),
    Text(Box<str>),
}

impl Key {
    fn of(id: &EventId) -> Self {
        let text = id.as_str();
        match Uuid::parse_str(text) {
            Ok(uuid) if uuid.hyphenated().encode_lower(&mut Uuid::encode_buffer()) == text => {
                Self::Uuid(uuid.into_bytes())
            }
            _ => Self::Text(text.into()),
        }
    }

    fn event_id(&self) -> EventId {
        EventId::spelled(match self {
            Self::Uuid(bytes) => Uuid::from_bytes(*bytes).to_string(),
            Self::Text(text) => text.to_string(),
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Location {
    id: Key,
    hash: [u8; 32],
    offset: u64,
    length: u64,
    blob: Option<Box<PayloadRef>>,
    active: Option<Active>,
    message: bool,
}

// A long session holds tens of thousands of these.
const _: () = assert!(std::mem::size_of::<Location>() <= 96);

/// Where a message stands in the active conversation, and the row of the record
/// that holds its current text: its own, or the newest revision.
#[derive(Clone, Copy, Debug)]
struct Active {
    order: u32,
    source: u32,
}

/// One active message, as [`Index::active`] lists them.
pub(crate) struct ActiveMessage<'a> {
    pub row: &'a Location,
    pub source: &'a Location,
    pub revised: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct RecordRef {
    pub id: EventId,
    pub hash: String,
    pub offset: u64,
    pub length: u64,
    pub blob: Option<PayloadRef>,
}

/// A row as the index file spells it.
#[derive(Serialize, Deserialize)]
struct Row {
    id: EventId,
    hash: String,
    offset: u64,
    length: u64,
    ordinal: usize,
    sparse: bool,
    message: bool,
    blob: Option<PayloadRef>,
    active: Option<ActiveRow>,
}

#[derive(Serialize, Deserialize)]
struct ActiveRow {
    order: usize,
    source: RecordRef,
    revised: bool,
}

impl Location {
    pub fn event_id(&self) -> EventId {
        self.id.event_id()
    }

    pub fn is(&self, id: &EventId) -> bool {
        self.id == Key::of(id)
    }

    pub fn hash(&self) -> String {
        crate::schema::hex_encode(&self.hash)
    }

    pub fn has_hash(&self, hash: &str) -> bool {
        digest(hash).is_some_and(|digest| digest == self.hash)
    }

    pub fn has_blob(&self) -> bool {
        self.blob.is_some()
    }

    pub fn reference(&self) -> RecordRef {
        RecordRef {
            id: self.event_id(),
            hash: self.hash(),
            offset: self.offset,
            length: self.length,
            blob: self.blob.as_deref().cloned(),
        }
    }
}

/// The bytes a stored content hash spells.
fn digest(hash: &str) -> Option<[u8; 32]> {
    if !crate::schema::is_lower_hex_64(hash) {
        return None;
    }
    let digit = |hex: u8| if hex <= b'9' { hex - b'0' } else { hex - b'a' + 10 };
    let mut digest = [0; 32];
    for (byte, &[high, low]) in digest.iter_mut().zip(hash.as_bytes().as_chunks().0) {
        *byte = (digit(high) << 4) | digit(low);
    }
    Some(digest)
}

fn position(index: usize) -> Result<u32, StoreError> {
    u32::try_from(index).map_err(|_| corrupt("index length overflow"))
}

/// Small indexes fit in a single cache line scan and avoid a per-session
/// HashMap allocation until a session grows past 32 events.
const BY_ID_HASH_THRESHOLD: usize = 32;

#[derive(Clone, Debug, Default)]
pub(crate) struct Index {
    rows: Vec<Location>,
    /// The first row of each identity, populated lazily once `rows.len() > BY_ID_HASH_THRESHOLD`.
    by_id: HashMap<Key, u32>,
    /// The file as this index last wrote it, and how many rows it carries. Those
    /// rows have not changed since.
    written: Option<(Stamp, usize)>,
}
impl Index {
    pub fn from_events(events: &[EventEnvelope]) -> Result<Self, StoreError> {
        let mut index = Self::with_capacity(events.len());
        for event in events {
            index.push(event)?;
        }
        Ok(index)
    }

    pub fn from_scanned(events: &[EventEnvelope], lengths: &[u64]) -> Result<Self, StoreError> {
        if events.len() != lengths.len() {
            return Self::from_events(events);
        }
        let mut index = Self::with_capacity(events.len());
        for (event, &length) in events.iter().zip(lengths) {
            index.push_sized(event, length)?;
        }
        Ok(index)
    }

    fn with_capacity(rows: usize) -> Self {
        Self {
            rows: Vec::with_capacity(rows),
            by_id: if rows > BY_ID_HASH_THRESHOLD {
                HashMap::with_capacity(rows)
            } else {
                HashMap::new()
            },
            written: None,
        }
    }

    pub fn push(&mut self, event: &EventEnvelope) -> Result<(), StoreError> {
        let length = u64::try_from(encode_record_line(event)?.len()).map_err(|_| corrupt("index length overflow"))?;
        self.push_sized(event, length)
    }

    fn push_sized(&mut self, event: &EventEnvelope, length: u64) -> Result<(), StoreError> {
        let message = matches!(event.kind.known(), Some(KnownEventKind::MessageAppended));
        self.insert(
            (&event.event_id, &event.content_hash),
            length,
            message,
            event.payload_ref.as_ref(),
        )
    }

    fn insert(
        &mut self,
        (id, hash): (&EventId, &str),
        length: u64,
        message: bool,
        blob: Option<&PayloadRef>,
    ) -> Result<(), StoreError> {
        let id = Key::of(id);
        let row = Location {
            id: id.clone(),
            hash: digest(hash)
                .filter(|_| length > 0)
                .ok_or_else(|| corrupt("invalid index location"))?,
            offset: self.end()?,
            length,
            blob: blob.cloned().map(Box::new),
            active: None,
            message,
        };
        let ordinal = position(self.rows.len())?;
        if !self.by_id.is_empty() {
            self.by_id.entry(id).or_insert(ordinal);
        } else if self.rows.len() >= BY_ID_HASH_THRESHOLD {
            self.by_id.reserve(self.rows.len() + 1);
            for (idx, existing) in self.rows.iter().enumerate() {
                self.by_id.entry(existing.id.clone()).or_insert(idx as u32);
            }
            self.by_id.entry(id).or_insert(ordinal);
        }
        self.rows.push(row);
        Ok(())
    }

    /// Where the next record starts.
    fn end(&self) -> Result<u64, StoreError> {
        self.rows.last().map_or(Ok(0), |row| {
            row.offset
                .checked_add(row.length)
                .ok_or_else(|| corrupt("index offset overflow"))
        })
    }

    /// Bring the index file up to date and report the file.
    ///
    /// A conversation only grows, so the file usually lacks nothing but the rows
    /// of the last commits. It is written anew when it is not the file this index
    /// wrote, or when an older row changed.
    pub fn publish(&mut self, path: &Path, disk: &mut Disk, probe: &ReadProbe) -> Result<Stamp, StoreError> {
        let written = self
            .written
            .take()
            .filter(|(stamp, _)| Stamp::read(path).is_ok_and(|now| now == *stamp));
        match written {
            Some((_, rows)) if rows == self.rows.len() => {}
            Some((stamp, rows)) => extend_derived(disk, path, (stamp.len, &self.bytes(rows)?), probe)?,
            None => publish_derived(disk, path, &self.bytes(0)?, probe)?,
        }
        let stamp = Stamp::read(path)?;
        self.written = Some((stamp.clone(), self.rows.len()));
        Ok(stamp)
    }

    /// The rows from the one at `first` on, as the file spells them.
    fn bytes(&self, first: usize) -> Result<Vec<u8>, StoreError> {
        let mut bytes = Vec::new();
        for (ordinal, row) in self.rows.iter().enumerate().skip(first) {
            let RecordRef {
                id,
                hash,
                offset,
                length,
                blob,
            } = row.reference();
            let active = match row.active {
                Some(active) => Some(ActiveRow {
                    order: active.order as usize,
                    source: self.source(active)?.reference(),
                    revised: active.source as usize != ordinal,
                }),
                None => None,
            };
            bytes.extend(encode(&Row {
                id,
                hash,
                offset,
                length,
                ordinal,
                sparse: ordinal.is_multiple_of(128),
                message: row.message,
                blob,
                active,
            })?);
            bytes.push(b'\n');
        }
        Ok(bytes)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, StoreError> {
        if !bytes.is_empty() && bytes.last() != Some(&b'\n') {
            return Err(corrupt("truncated index"));
        }
        let mut index = Self::default();
        // A revision stands after the message it replaces.
        let mut actives = Vec::new();
        for line in bytes.split_inclusive(|b| *b == b'\n') {
            let row: Row = decode(line)?;
            let ordinal = index.rows.len();
            if row.ordinal != ordinal || row.offset != index.end()? || row.sparse != ordinal.is_multiple_of(128) {
                return Err(corrupt("invalid index location"));
            }
            index.insert((&row.id, &row.hash), row.length, row.message, row.blob.as_ref())?;
            if let Some(active) = row.active {
                actives.push((ordinal, active));
            }
        }
        for (ordinal, active) in actives {
            let source = index.position(&active.source.id)?;
            if index.rows[source].reference() != active.source || active.revised != (source != ordinal) {
                return Err(corrupt("invalid active source"));
            }
            index.rows[ordinal].active = Some(Active {
                order: position(active.order)?,
                source: position(source)?,
            });
        }
        Ok(index)
    }

    fn position_of_key(&self, key: &Key) -> Option<usize> {
        if !self.by_id.is_empty() {
            return self.by_id.get(key).map(|&row| row as usize);
        }
        self.rows.iter().position(|row| &row.id == key)
    }

    fn position(&self, id: &EventId) -> Result<usize, StoreError> {
        self.position_of_key(&Key::of(id))
            .ok_or_else(|| corrupt("indexed event absent"))
    }

    pub fn find(&self, id: &EventId) -> Option<&Location> {
        self.rows.get(self.position_of_key(&Key::of(id))?)
    }

    pub fn contains(&self, id: &EventId) -> bool {
        self.position_of_key(&Key::of(id)).is_some()
    }

    pub fn get(&self, id: &EventId) -> Result<&Location, StoreError> {
        self.find(id).ok_or_else(|| corrupt("indexed event absent"))
    }

    pub fn last(&self) -> Option<&Location> {
        self.rows.last()
    }

    pub fn project(&mut self, graph: &EventGraph, projection: &Projection) -> Result<(), StoreError> {
        let mut revisions = HashMap::new();
        for id in graph.ancestry(projection.head())? {
            if let crate::projection_payload::Payload::Revised(payload) = &graph.payloads[&id] {
                revisions.insert(payload.target_event_id.clone(), id);
            }
        }
        self.written = None;
        for row in &mut self.rows {
            row.active = None;
        }
        for (order, message) in projection.active_messages().iter().enumerate() {
            let source = revisions.get(&message.event_id).unwrap_or(&message.event_id);
            self.activate(&message.event_id, order, source)?;
        }
        Ok(())
    }

    pub fn activate_append(&mut self, id: &EventId, order: usize) -> Result<(), StoreError> {
        self.activate(id, order, id)
    }

    fn activate(&mut self, id: &EventId, order: usize, source: &EventId) -> Result<(), StoreError> {
        let active = Active {
            order: position(order)?,
            source: position(self.position(source)?)?,
        };
        let row = self.position(id)?;
        if self.written.as_ref().is_some_and(|(_, rows)| row < *rows) {
            self.written = None;
        }
        self.rows[row].active = Some(active);
        Ok(())
    }

    fn source(&self, active: Active) -> Result<&Location, StoreError> {
        self.rows
            .get(active.source as usize)
            .ok_or_else(|| corrupt("active source absent"))
    }

    /// The record that holds the current text of an active message.
    pub fn active_source(&self, id: &EventId) -> Result<&Location, StoreError> {
        let active = self.get(id)?.active.ok_or_else(|| corrupt("active source absent"))?;
        self.source(active)
    }

    /// The active messages in conversation order, which have to be `count`.
    pub fn active(&self, count: usize) -> Result<Vec<ActiveMessage<'_>>, StoreError> {
        let mut rows: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(ordinal, row)| Some((row.active?, ordinal, row)))
            .collect();
        rows.sort_unstable_by_key(|(active, ..)| active.order);
        if rows.len() != count
            || rows
                .iter()
                .enumerate()
                .any(|(n, (active, ..))| n != active.order as usize)
        {
            return Err(corrupt("active index coverage mismatch"));
        }
        rows.into_iter()
            .map(|(active, ordinal, row)| {
                Ok(ActiveMessage {
                    row,
                    source: self.source(active)?,
                    revised: active.source as usize != ordinal,
                })
            })
            .collect()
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
    let (event, canonical) = crate::schema::decode_original_line(scratch)?;
    if !canonical || event.session_id != *id || event.event_id != location.id || event.content_hash != location.hash {
        return Err(corrupt("indexed original mismatch"));
    }
    if let Some(reference) = &event.payload_ref {
        event.hydrate_from_blob(&probe.read(&paths.blob_file(id, &reference.sha256)?)?)?;
    }
    Ok(event)
}

#[cfg(test)]
#[path = "index_tests.rs"]
mod tests;
