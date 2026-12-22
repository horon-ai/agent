//! Bounded body cache plus complete active coverage in the original offset index.
use crate::cache_io::{json_error, json_len};
use crate::cache_values::{CachedValue, INLINE_TAIL_BYTES, PayloadField, PayloadSource};
use crate::index::Index;
use crate::projection_payload::Payload;
use crate::*;
use horon_agent_time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

pub(crate) fn prompt_title(message: &horon_agent_session_types::StoredMessage) -> Option<String> {
    use horon_agent_message_types::{ContentBlock, Role};
    if message.role != Role::User || message.display_role.is_some() {
        return None;
    }
    let mut texts = message.content.iter().filter_map(|block| match block {
        ContentBlock::Text { text, .. } => Some(text.as_str()),
        _ => None,
    });
    let first = texts.next()?;
    if first.trim_start().starts_with("<system-reminder>") {
        return None;
    }
    std::iter::once(first)
        .chain(texts)
        .find_map(horon_agent_session_types::prompt_title)
}

/// A recent message as the text its checkpoint carries: a session keeps it for as
/// long as it is open, and only a load reads it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct InlineMessage {
    event_id: EventId,
    message: Box<RawValue>,
}

impl InlineMessage {
    fn of(message: &ProjectedMessage) -> Result<Self, StoreError> {
        Ok(Self {
            event_id: message.event_id.clone(),
            message: serde_json::value::to_raw_value(&message.message).map_err(json_error)?,
        })
    }

    fn projected(&self) -> Result<ProjectedMessage, StoreError> {
        Ok(ProjectedMessage {
            event_id: self.event_id.clone(),
            message: serde_json::from_str(self.message.get()).map_err(json_error)?,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct CachedContext {
    pub session_id: SessionId,
    pub head: EventId,
    pub metadata: CachedValue<SessionMetadata>,
    pub archive: Option<CachedValue<ArchiveChangedPayload>>,
    pub compaction: Option<(EventId, CachedValue<CompactedPayload>)>,
    pub activity_at: Timestamp,
    #[serde(default)]
    pub first_prompt_title: Option<String>,
    pub active_count: usize,
    pub inline_from: usize,
    pub tail: Vec<InlineMessage>,
}

impl CachedContext {
    pub fn build(graph: &EventGraph, projection: &Projection, index: &Index) -> Result<Self, StoreError> {
        let chain = graph.ancestry(projection.head())?;
        let metadata_id = chain
            .iter()
            .rev()
            .find(|id| matches!(graph.payloads[*id], Payload::Created(_) | Payload::Metadata(_)))
            .ok_or_else(|| crate::recovery::corrupt("metadata source absent"))?;
        let metadata = CachedValue::capture(
            projection.metadata(),
            PayloadSource {
                record: index.get(metadata_id)?.reference(),
                field: PayloadField::Metadata,
            },
        )?;
        let archive = match projection.archive() {
            Some(value) => {
                let id = chain
                    .iter()
                    .rev()
                    .find(|id| matches!(graph.payloads[*id], Payload::Archive(_)))
                    .ok_or_else(|| crate::recovery::corrupt("archive source absent"))?;
                Some(CachedValue::capture(
                    value,
                    PayloadSource {
                        record: index.get(id)?.reference(),
                        field: PayloadField::Whole,
                    },
                )?)
            }
            None => None,
        };
        let compaction = match projection.compaction() {
            Some((id, value)) => Some((
                id.clone(),
                CachedValue::capture(
                    value,
                    PayloadSource {
                        record: index.get(id)?.reference(),
                        field: PayloadField::Whole,
                    },
                )?,
            )),
            None => None,
        };
        let active = projection.active_messages();
        let mut context = Self {
            session_id: projection.session_id().clone(),
            head: projection.head().clone(),
            metadata,
            archive,
            compaction,
            activity_at: graph
                .event(projection.head())
                .ok_or_else(|| crate::recovery::corrupt("head absent"))?
                .timestamp,
            first_prompt_title: projection.messages().iter().find_map(|m| prompt_title(&m.message)),
            active_count: active.len(),
            inline_from: 0,
            tail: Vec::new(),
        };
        // `push` fills the title from the oldest active message that carries one
        // when the full message list yielded none.
        if context.first_prompt_title.is_none() {
            context.first_prompt_title = active.iter().find_map(|m| prompt_title(&m.message));
        }
        context.inline_from = inline_suffix(active, index)?;
        context.tail = active[context.inline_from..]
            .iter()
            .map(InlineMessage::of)
            .collect::<Result<_, _>>()?;
        Ok(context)
    }

    pub fn push(&mut self, message: &ProjectedMessage, inline_original: bool) -> Result<(), StoreError> {
        if self.first_prompt_title.is_none() {
            self.first_prompt_title = prompt_title(&message.message);
        }
        self.active_count = self
            .active_count
            .checked_add(1)
            .ok_or_else(|| crate::recovery::corrupt("active count overflow"))?;
        if inline_original && json_len(message)? <= INLINE_TAIL_BYTES {
            self.tail.push(InlineMessage::of(message)?);
            while json_len(&self.tail)? > INLINE_TAIL_BYTES {
                self.tail.remove(0);
            }
        } else {
            self.tail.clear();
        }
        self.inline_from = self
            .active_count
            .checked_sub(self.tail.len())
            .ok_or_else(|| crate::recovery::corrupt("invalid inline coverage"))?;
        Ok(())
    }

    pub fn materialize(
        &self,
        store: (&SessionPaths, &ReadProbe),
        index: Option<&Index>,
    ) -> Result<crate::checkpoint::RecentContext, StoreError> {
        let (paths, probe) = store;
        let source = (paths, &self.session_id);
        let mut log = None;
        let mut scratch = Vec::new();
        let mut tail = Vec::with_capacity(self.active_count);
        if self.inline_from > 0 {
            let index = index.ok_or_else(|| crate::recovery::corrupt("active index required"))?;
            for message in index.active(self.active_count)?.into_iter().take(self.inline_from) {
                let payload = PayloadSource {
                    record: message.source.reference(),
                    field: if message.revised {
                        PayloadField::Replacement
                    } else {
                        PayloadField::Message
                    },
                };
                tail.push(ProjectedMessage {
                    event_id: message.row.event_id(),
                    message: payload.resolve_with_log(source, probe, &mut log, &mut scratch)?,
                });
            }
        }
        tail.extend(self.tail_messages()?);
        if tail.len() != self.active_count {
            return Err(crate::recovery::corrupt("active context coverage mismatch"));
        }
        let compaction = match &self.compaction {
            Some((id, value)) => Some((
                id.clone(),
                value.resolve_with_log(source, probe, &mut log, &mut scratch)?,
            )),
            None => None,
        };
        let archive = match &self.archive {
            Some(value) => Some(value.resolve_with_log(source, probe, &mut log, &mut scratch)?),
            None => None,
        };
        Ok(crate::checkpoint::RecentContext {
            session_id: self.session_id.clone(),
            head: self.head.clone(),
            metadata: self.metadata.resolve_with_log(source, probe, &mut log, &mut scratch)?,
            archive,
            compaction,
            tail,
            activity_at: self.activity_at,
        })
    }

    /// The newest messages, which this cache holds itself.
    pub fn tail_messages(&self) -> Result<Vec<ProjectedMessage>, StoreError> {
        self.tail.iter().map(InlineMessage::projected).collect()
    }

    pub fn materialize_stub(
        &self,
        store: (&SessionPaths, &ReadProbe),
    ) -> Result<crate::checkpoint::StubContext, StoreError> {
        let (paths, probe) = store;
        let source = (paths, &self.session_id);
        let mut log = None;
        let mut scratch = Vec::new();
        let compaction = match &self.compaction {
            Some((id, value)) => Some((
                id.clone(),
                value.resolve_with_log(source, probe, &mut log, &mut scratch)?,
            )),
            None => None,
        };
        let archive = match &self.archive {
            Some(value) => Some(value.resolve_with_log(source, probe, &mut log, &mut scratch)?),
            None => None,
        };
        Ok(crate::checkpoint::StubContext {
            session_id: self.session_id.clone(),
            head: self.head.clone(),
            metadata: self.metadata.resolve_with_log(source, probe, &mut log, &mut scratch)?,
            archive,
            compaction,
            active_count: self.active_count,
            activity_at: self.activity_at,
        })
    }
}

/// First resident index of the cold inline suffix.
///
/// [`CachedContext::push`] leaves the longest suffix whose canonical array
/// bytes fit in [`INLINE_TAIL_BYTES`]: it only appends the newest message and
/// drops from the front while the array is over budget, and a blob-backed
/// message or one that cannot fit even alone clears the run. That fixpoint is
/// the same suffix found by walking back from the newest active message once,
/// so a cold rebuild never re-serializes the tail for every earlier message.
fn inline_suffix(active: &[ProjectedMessage], index: &Index) -> Result<usize, StoreError> {
    if active.is_empty() {
        return Ok(0);
    }
    // Complete coverage: every active message still names an indexed original
    // with a resident source, whether or not it survives into the suffix.
    let mut after_blob = 0;
    for (position, message) in active.iter().enumerate() {
        if index.active_source(&message.event_id)?.has_blob() {
            after_blob = position + 1;
        }
    }
    // The empty array is `[]`; each message adds its bytes and, after the
    // first resident one, the separating comma.
    let mut array_bytes = 2usize;
    let mut start = active.len();
    for message in active[after_blob..].iter().rev() {
        let separator = usize::from(start < active.len());
        let next = array_bytes.saturating_add(separator).saturating_add(json_len(message)?);
        if next > INLINE_TAIL_BYTES {
            break;
        }
        array_bytes = next;
        start -= 1;
    }
    Ok(start)
}
