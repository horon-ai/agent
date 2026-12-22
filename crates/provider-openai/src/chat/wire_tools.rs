//! The tool catalog as a request carries it, built once for all sessions.
//!
//! Every session of a daemon runs on a fork of one profile's provider and most
//! of them send the same tools. The converted catalog is therefore kept beside
//! the profile and shared by its forks, as the text a request contains: a JSON
//! tree of the same catalog takes several times the memory, and every request
//! had to copy it.

use horon_agent_message_types::ToolDefinition;
use horon_agent_message_types::degradation::DegradationReceipt;
use horon_agent_schema_dialect::LearnedQuirks;
use serde::ser::SerializeMap;
use serde_json::value::RawValue;
use serde_json::{Map, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Distinct catalogs kept per profile: a main session, a few child agents and
/// an SDK caller each send their own.
const KEPT: usize = 8;

/// The `tools` field of a request body.
pub(super) enum ToolsField {
    /// The finished text, for a wire that sends the catalog as it is.
    Text(Box<RawValue>),
    /// The tree, for a wire that still marks cache breakpoints in it.
    Tree(Value),
}

impl ToolsField {
    pub(super) fn text(tools: Value) -> Self {
        match serde_json::value::to_raw_value(&tools) {
            Ok(text) => Self::Text(text),
            Err(_) => Self::Tree(tools),
        }
    }
}

pub(super) struct WireTools {
    epoch: u64,
    learned: LearnedQuirks,
    inputs: Vec<ToolDefinition>,
    /// `None` when no definition reaches this wire.
    pub(super) field: Option<ToolsField>,
    pub(super) receipts: Vec<DegradationReceipt>,
}

/// The converted catalogs of one profile, newest use first.
#[derive(Default)]
pub(super) struct WireToolsCache {
    /// Bumped whenever schema recovery learns a construct, so a catalog that was
    /// being built meanwhile is not kept.
    epoch: AtomicU64,
    kept: Mutex<VecDeque<Arc<WireTools>>>,
}

impl WireToolsCache {
    fn kept(&self) -> MutexGuard<'_, VecDeque<Arc<WireTools>>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The catalog of `tools`, converted by `build` when no request sent it yet.
    ///
    /// `learned` reads what schema recovery learned about this wire's dialect.
    pub(super) fn get(
        &self,
        tools: &[ToolDefinition],
        learned: impl Fn() -> LearnedQuirks,
        build: impl FnOnce(&mut Vec<DegradationReceipt>) -> Option<ToolsField>,
    ) -> Arc<WireTools> {
        let epoch = self.epoch.load(Ordering::Acquire);
        let known = learned();
        if let Some(entry) = newest(&mut self.kept(), epoch, &known, tools) {
            return entry;
        }

        let mut receipts = Vec::new();
        let field = build(&mut receipts);
        let entry = Arc::new(WireTools {
            epoch,
            learned: known,
            inputs: tools.to_vec(),
            field,
            receipts,
        });
        if self.epoch.load(Ordering::Acquire) == epoch && learned() == entry.learned {
            let mut kept = self.kept();
            // Sessions that start together build one catalog at the same time;
            // all of them take the copy that was finished first.
            if let Some(first) = newest(&mut kept, epoch, &entry.learned, tools) {
                return first;
            }
            kept.push_front(Arc::clone(&entry));
            kept.truncate(KEPT);
        }
        entry
    }

    /// Forget every catalog after the endpoint rejected one of their schemas.
    pub(super) fn invalidate(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        self.kept().clear();
    }
}

/// The kept catalog of `tools`, moved to the front.
fn newest(
    kept: &mut VecDeque<Arc<WireTools>>,
    epoch: u64,
    learned: &LearnedQuirks,
    tools: &[ToolDefinition],
) -> Option<Arc<WireTools>> {
    let found = kept
        .iter()
        .position(|entry| entry.epoch == epoch && entry.learned == *learned && entry.inputs == tools)?;
    let entry = kept.remove(found)?;
    kept.push_front(Arc::clone(&entry));
    Some(entry)
}

/// Serialize `body`, writing `tools` where its `tools` field is a null placeholder.
pub(super) fn body_bytes(body: &Value, tools: Option<&RawValue>) -> serde_json::Result<Vec<u8>> {
    match (body, tools) {
        (Value::Object(fields), Some(tools)) => serde_json::to_vec(&WithTools { fields, tools }),
        _ => serde_json::to_vec(body),
    }
}

struct WithTools<'a> {
    fields: &'a Map<String, Value>,
    tools: &'a RawValue,
}

impl serde::Serialize for WithTools<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.fields.len()))?;
        for (key, value) in self.fields {
            if key == "tools" && value.is_null() {
                map.serialize_entry(key, self.tools)?;
            } else {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}
