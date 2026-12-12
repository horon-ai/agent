//! Read-only adapter from session originals to the Local summarizer.
//!
//! The session store owns both layouts: the canonical event log and the
//! preserved pre-0.2 snapshot. This module only chooses the reader for each
//! discovered source and refuses a session whose metadata history spans more
//! than one project.

use crate::memory_backends::bank::ProjectIdentity;
use crate::session::{Session, StoredMessage};
use horon_agent_session_store::{legacy::LegacySource, reader};
use std::collections::HashSet;
use std::path::Path;

/// Read one discovered session and report the parts the summarizer needs.
///
/// Parent, working directory, and messages come from the same reader the
/// session store uses for its own loads, so a session written by a current or
/// older build is summarized from its real history rather than a copied format.
pub(super) fn load_session_source(
    home: &Path,
    source: &reader::SessionSource,
) -> Option<(Option<String>, Option<String>, Vec<StoredMessage>)> {
    match source.layout {
        reader::SourceLayout::Canonical => {
            let session = match Session::load_from_path(&source.snapshot) {
                Ok(session) => session,
                Err(err) => {
                    crate::logging::debug(&format!(
                        "local::discovery: failed loading {}: {err}",
                        source.snapshot.display()
                    ));
                    return None;
                }
            };
            // Sessions recorded before the epoch field existed only carry the final
            // directory. Their raw metadata history is the only way to tell that the
            // conversation moved between projects.
            if session.working_dir_epochs.is_empty() {
                let raw = match source.raw() {
                    Ok(raw) => raw,
                    Err(err) => {
                        crate::logging::debug(&format!(
                            "local::discovery: failed reading {}: {err}",
                            source.snapshot.display()
                        ));
                        return None;
                    }
                };
                if session_crossed_projects(&raw) {
                    return None;
                }
            }
            let parent_id = session.parent_id.clone();
            let last_epoch = session.working_dir_epochs.last();
            let epoch_start = last_epoch.map(|epoch| epoch.start_position);
            let off_ranges = &session.memory_off_ranges;
            let messages: Vec<_> = session
                .history_messages()
                .unwrap_or_else(|_| session.active_context().to_vec())
                .into_iter()
                .enumerate()
                .filter(|(position, _)| {
                    epoch_start.is_none_or(|start| *position >= start)
                        && !off_ranges.iter().any(|range| range.contains(*position))
                })
                .map(|(_, message)| message)
                .collect();
            let working_dir = last_epoch
                .map(|epoch| epoch.dir.clone())
                .or_else(|| session.working_dir.clone());
            Some((parent_id, working_dir, messages))
        }
        reader::SourceLayout::Legacy => {
            let legacy = match LegacySource::new(home, source.session_id.clone()) {
                Ok(legacy) => legacy,
                Err(err) => {
                    crate::logging::debug(&format!(
                        "local::discovery: legacy source {} unavailable: {err}",
                        source.session_id.as_str()
                    ));
                    return None;
                }
            };
            let read = match legacy.read() {
                Ok(read) => read,
                Err(err) => {
                    crate::logging::debug(&format!(
                        "local::discovery: failed reading legacy {}: {err}",
                        source.session_id.as_str()
                    ));
                    return None;
                }
            };
            Some((read.metadata.parent_id, read.metadata.working_dir, read.messages))
        }
    }
}

/// True when the session's recorded working directories span more than one project.
///
/// A session that moved to another project keeps one final `working_dir`, so
/// discovery cannot attribute its earlier conversation to the new project.
/// Reading the metadata history avoids putting project A's conversation into
/// project B's memory; a session that leaves and returns stays in one bank.
fn session_crossed_projects(raw: &[u8]) -> bool {
    let mut slugs = HashSet::new();
    for line in raw.split(|byte| *byte == b'\n') {
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(line) else {
            continue;
        };
        let kind = value.get("kind").and_then(serde_json::Value::as_str).unwrap_or("");
        if kind != "session_created" && kind != "metadata_changed" {
            continue;
        }
        let Some(working_dir) = value
            .pointer("/payload/metadata/working_dir")
            .and_then(serde_json::Value::as_str)
        else {
            continue;
        };
        slugs.insert(ProjectIdentity::from_working_dir(Some(working_dir)).bank_slug);
        if slugs.len() > 1 {
            return true;
        }
    }
    false
}
