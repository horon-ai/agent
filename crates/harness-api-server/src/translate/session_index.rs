//! What the session catalog holds, as the bridge reads it.

use super::{BridgeState, RecentSessionIndexEntry, store};
use std::path::{Path, PathBuf};

impl BridgeState {
    /// One session's index entry, read from that session alone: every create,
    /// attach and file read asks for it, and a store holds thousands.
    pub(super) fn session_index_entry(session_id: &str) -> Result<Option<RecentSessionIndexEntry>, store::StoreError> {
        let Some((home, paths)) = Self::session_store()? else {
            return Ok(None);
        };
        let id = store::SessionId::parse(session_id)?;
        if !paths.events_log(&id)?.exists() {
            return Ok(None);
        }
        let row = store::catalog::row(&paths, &id, store::ReadProbe::default())?;
        Ok(Some(Self::index_entry(&home, row)))
    }

    /// The agent home and the session store in it, once there is a store.
    fn session_store() -> Result<Option<(PathBuf, store::SessionPaths)>, store::StoreError> {
        let Some(home) = Self::horon_agent_home() else {
            return Ok(None);
        };
        let home = if home.exists() { home.canonicalize()? } else { home };
        let paths = store::SessionPaths::new(home.join("sessions"));
        store::legacy::require_index_migration(&paths)?;
        Ok(paths.root().exists().then_some((home, paths)))
    }

    pub(super) fn recent_session_index_entries() -> Result<Vec<RecentSessionIndexEntry>, store::StoreError> {
        let Some((home, paths)) = Self::session_store()? else {
            return Ok(Vec::new());
        };
        // Legacy-only directories predate the private event layout. Keep their
        // bounded compatibility reader; only event directories enter the catalog.
        let has_events = std::fs::read_dir(paths.root())?
            .any(|entry| entry.is_ok_and(|entry| entry.path().join("events.jsonl").exists()));
        if !has_events {
            return Ok(Vec::new());
        }
        // One directory the private-path check refuses must not fail the whole
        // picker: the listing keeps going and the operator gets the path and mode
        // to repair from the log.
        let listing = store::catalog::list_with_skipped(&paths, store::ReadProbe::default())?;
        for skipped in &listing.skipped {
            horon_agent_base::logging::warn(&skipped.warning());
        }
        Ok(listing
            .rows
            .into_iter()
            .map(|row| Self::index_entry(&home, row))
            .collect())
    }

    fn index_entry(home: &Path, row: store::catalog::Summary) -> RecentSessionIndexEntry {
        let id = row.session_id.as_str();
        let live_todo = ["", "-plan"]
            .iter()
            .any(|suffix| home.join(format!("todos/{id}{suffix}.json")).exists());
        let todo_title = if live_todo {
            let snapshot = horon_agent_todo_policy::store::load_snapshot(home, id);
            horon_agent_todo_policy::derive_session_title(&snapshot.todos, &snapshot.plan)
        } else {
            row.todo_title
        };
        RecentSessionIndexEntry {
            session_id: id.to_owned(),
            has_parent: row.has_parent,
            working_dir: row.working_dir,
            generated_title: row.generated_title,
            custom_title: row.custom_title,
            todo_title,
            saved: row.saved,
            save_label: row.save_label,
            updated_at_ms: row.metadata_updated_at.timestamp_millis(),
            last_active_at_ms: row.last_active_at_ms,
            archived: row.archived,
        }
    }
}
