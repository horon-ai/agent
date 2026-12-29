//! Bounded listing records; public summaries resolve metadata, never conversation bodies.
use crate::cache_io::Stamp;
use crate::cache_values::CachedValue;
use crate::context_cache::CachedContext;
use crate::*;
use horon_agent_time::Timestamp;
use serde::{Deserialize, Serialize};

/// The metadata extension of a session with a parent that a person goes on in: a
/// fork, a handoff or a recovered copy. Every other child belongs to an agent.
pub const BRANCH_EXTENSION: &str = "branch";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Summary {
    pub session_id: SessionId,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_parent: bool,
    /// A child a person opened to go on in, such as a fork; see [`BRANCH_EXTENSION`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub branch: bool,
    pub head: EventId,
    pub title: Option<String>,
    pub custom_title: Option<String>,
    pub working_dir: Option<String>,
    pub saved: bool,
    pub save_label: Option<String>,
    pub updated_at: Timestamp,
    pub metadata_updated_at: Timestamp,
    pub last_active_at_ms: Option<i64>,
    pub generated_title: Option<String>,
    pub todo_title: Option<String>,
    pub archived: bool,
    pub(crate) source: Option<Stamp>,
}

impl Summary {
    /// The name this session goes by: the one a person gave, then the one its
    /// work or a model gave.
    pub fn given_title(&self) -> Option<&str> {
        let save_label = self.saved.then_some(self.save_label.as_deref()).flatten();
        [
            self.custom_title.as_deref(),
            save_label,
            self.todo_title.as_deref(),
            self.generated_title.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|title| !title.is_empty())
    }
}

/// One entry under the store root that a listing refused.
///
/// The reason is the store's own refusal, so it names the path and, where the
/// platform reports one, the mode, or the session whose originals are damaged. A
/// listing keeps going without the entry and hands this to its caller, which logs
/// [`SkippedEntry::warning`] so an operator can find the directory to repair. The
/// store never repairs it: a permissive directory may have been tampered with, so
/// the decision is the operator's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkippedEntry {
    /// The entry under the store root that was not listed.
    pub path: std::path::PathBuf,
    /// Why the store refused it, naming the path it refused.
    pub reason: String,
}

impl SkippedEntry {
    /// The one-line warning a caller logs when it would rather not lose the skip.
    pub fn warning(&self) -> String {
        format!("session listing skipped: {}", self.reason)
    }
}

/// The rows a listing found, plus the entries it refused.
#[derive(Clone, Debug, Default)]
pub struct SessionListing {
    /// The sessions a caller can show, newest first.
    pub rows: Vec<Summary>,
    /// One entry per refused directory, in store-root order.
    pub skipped: Vec<SkippedEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct CatalogEntry {
    pub session_id: SessionId,
    pub head: EventId,
    pub metadata: CachedValue<SessionMetadata>,
    pub archive: Option<CachedValue<ArchiveChangedPayload>>,
    pub activity_at: Timestamp,
    #[serde(default)]
    pub first_prompt_title: Option<String>,
    pub source: Stamp,
}

/// The activity clock a mirror records, when it parses at all.
///
/// A mirror the loader can read but the listing cannot is still a mirror: the
/// caller falls back to the log's own activity instead of failing the listing.
fn recorded_activity(path: &std::path::Path, probe: &ReadProbe) -> Option<i64> {
    #[derive(Deserialize)]
    struct LocalActivity {
        last_active_at: Option<Timestamp>,
    }
    // Both failures below are the documented fallback, not a lost error: an
    // unreadable or unparsable mirror means "no recorded activity", and the
    // caller then lists the session by the log's own activity clock.
    let bytes = match probe.bounded(path) {
        Ok(bytes) => bytes,
        Err(_unreadable) => return None,
    };
    match serde_json::from_slice::<LocalActivity>(&bytes) {
        Ok(activity) => activity.last_active_at.map(|time| time.timestamp_millis()),
        Err(_unparsable) => None,
    }
}

impl CatalogEntry {
    pub fn new(context: &CachedContext, source: Stamp) -> Self {
        Self {
            session_id: context.session_id.clone(),
            head: context.head.clone(),
            metadata: context.metadata.clone(),
            archive: context.archive.clone(),
            activity_at: context.activity_at,
            first_prompt_title: context.first_prompt_title.clone(),
            source,
        }
    }

    pub fn materialize(&self, paths: &SessionPaths, probe: &ReadProbe) -> Result<Summary, StoreError> {
        let source = (paths, &self.session_id);
        let metadata = self.metadata.resolve(source, probe)?;
        let archive = match &self.archive {
            Some(value) => Some(value.resolve(source, probe)?),
            None => None,
        };
        let extensions = &metadata.legacy_extensions;
        let imported = extensions.get("legacy_index_display");
        let imported_text = |key: &str| {
            imported
                .and_then(|row| row.get(key))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        };
        let imported_display = imported.and_then(|row| {
            ["custom_title", "save_label", "todo_title", "generated_title"]
                .into_iter()
                .filter(|key| *key != "save_label" || row["saved"].as_i64() == Some(1))
                .filter_map(|key| row[key].as_str())
                .map(str::trim)
                .find(|value| !value.is_empty())
        });
        let generated_title = if imported.is_some() && metadata.title.as_deref() == imported_display {
            imported_text("generated_title")
        } else {
            metadata.title.clone()
        }
        .or_else(|| self.first_prompt_title.clone());
        let historical_activity = extensions.get("last_active_at_ms").and_then(serde_json::Value::as_i64);
        let local_path = paths.session_dir(&self.session_id)?.join("local-runtime.json");
        let recorded_activity = match std::fs::symlink_metadata(&local_path) {
            // A mirror that a crash left empty, or one an older build never
            // finished writing, states no clock: the listing falls back instead.
            Ok(mirror) if mirror.is_file() && mirror.len() > 0 => {
                recorded_activity(&local_path, probe).or(historical_activity)
            }
            Ok(_) => historical_activity,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => historical_activity,
            Err(error) => return Err(error.into()),
        };
        // A binding written when the session was taken over carries that
        // activation, not the last batch of a long turn: the log's own activity
        // is newer then, and the listing sorts by what actually happened last.
        let last_active_at_ms = recorded_activity.map(|recorded| recorded.max(self.activity_at.timestamp_millis()));
        Ok(Summary {
            session_id: self.session_id.clone(),
            has_parent: metadata.parent_id.is_some(),
            branch: extensions.contains_key(BRANCH_EXTENSION),
            head: self.head.clone(),
            metadata_updated_at: metadata.updated_at,
            last_active_at_ms,
            generated_title,
            todo_title: imported_text("todo_title"),
            title: metadata.title,
            custom_title: metadata.custom_title,
            working_dir: metadata.working_dir,
            saved: metadata.saved,
            save_label: metadata.save_label,
            updated_at: metadata.updated_at.max(self.activity_at),
            archived: archive.is_some_and(|a| a.archived),
            source: Some(self.source.clone()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_title_ignores_save_label_when_session_is_not_saved() {
        let mut summary = Summary {
            session_id: SessionId::parse("unsaved_label").unwrap(),
            has_parent: false,
            branch: false,
            head: EventId::new_v4(),
            metadata_updated_at: Timestamp::now(),
            last_active_at_ms: None,
            generated_title: Some("generated".into()),
            todo_title: None,
            title: Some("first prompt".into()),
            custom_title: None,
            working_dir: None,
            saved: false,
            save_label: Some("stale bookmark".into()),
            updated_at: Timestamp::now(),
            archived: false,
            source: None,
        };
        assert_eq!(summary.given_title(), Some("generated"));
        summary.saved = true;
        assert_eq!(summary.given_title(), Some("stale bookmark"));
    }
}
