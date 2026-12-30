//! Cold reconstruction releases the temporary full-history projection before returning.
use super::Session;
use super::event_actor::Writer;
use super::event_store::{EventState, graph_from_scan, selected};
use anyhow::{Context, Result, ensure};
use horon_agent_session_store as store;
use std::sync::Arc;

impl Session {
    pub(super) fn load_events(paths: store::SessionPaths, id: store::SessionId) -> Result<Self> {
        Self::load_events_mode(paths, id, true)
    }

    pub(super) fn load_startup_stub_events(paths: store::SessionPaths, id: store::SessionId) -> Result<Self> {
        Self::load_events_mode(paths, id, false)
    }

    /// Bring the derived files of a stored session up to date. `false` when
    /// another process owns the session: it writes them itself, a moment after
    /// each commit, and a load that reads the originals does not need them.
    fn repair_caches(
        paths: &store::SessionPaths,
        id: &store::SessionId,
        head: Option<&store::EventId>,
    ) -> Result<bool> {
        let cache = store::checkpoint::SessionCache::new(paths.clone(), store::ReadProbe::default());
        match cache.coverage(id, head) {
            Ok(_) => Ok(true),
            Err(error) if error.code == store::StoreErrorCode::Busy => match Writer::registered(paths, id)? {
                Some(writer) => {
                    let selected = head.cloned();
                    writer.call(move |writer| {
                        Ok(writer.refresh_stub_cache(selected.as_ref(), store::ReadProbe::default())?)
                    })?;
                    Ok(true)
                }
                None => Ok(false),
            },
            Err(error) => Err(error.into()),
        }
    }

    fn load_events_mode(paths: store::SessionPaths, id: store::SessionId, include_transcript: bool) -> Result<Self> {
        super::event_origin::validate_sources(&paths, &id)?;
        let external_source = super::event_store::external_source(&paths, &id)?;
        let restored = if include_transcript {
            super::event_cache::restore(&paths, &id)?
        } else {
            super::event_cache::restore_startup_stub(&paths, &id)?
        };
        if let Some(mut session) = restored {
            session.event_state.external_source = external_source.map(Box::new);
            return Ok(session);
        }
        let head = selected(&paths, &id)?;
        // A process that resumes this session once has read its log already, and
        // the caches it would repair here go stale with its first commit.
        let resumed = store::resume_once::scan(&paths, &id)?;
        let resumes_once = resumed.is_some();
        let (report, owned_elsewhere) = match resumed {
            Some(report) => (report, false),
            None => {
                let owned_elsewhere = !Self::repair_caches(&paths, &id, head.as_ref())?;
                (std::sync::Arc::new(store::full_scan(&paths, &id)?), owned_elsewhere)
            }
        };
        // An incomplete last line is the owner's next record; without an owner it
        // is what a crash left.
        ensure!(
            owned_elsewhere || report.torn_tail.is_empty() || report.damage.is_some(),
            "incomplete original tail requires writer recovery"
        );
        let scanned = report.complete_offset;
        let event_graph = graph_from_scan(&paths, &id, &report)?;
        drop(report);
        let projection = event_graph.replay(head.as_ref())?;
        let mut tools = super::event_tools::ToolChain::default();
        for message in projection.messages() {
            tools.append(&message.message)?;
        }
        let mut value = serde_json::to_value(projection.metadata())?;
        let object = value.as_object_mut().context("session metadata must be an object")?;
        object.insert("id".into(), serde_json::json!(id.as_str()));
        object.insert(
            "messages".into(),
            serde_json::json!(
                projection
                    .active_messages()
                    .iter()
                    .map(|m| &m.message)
                    .collect::<Vec<_>>()
            ),
        );
        let extensions = projection.metadata().legacy_extensions.clone();
        object.remove("legacy_extensions");
        for (key, value) in extensions {
            object.entry(key).or_insert(value);
        }
        let mut auxiliary = serde_json::Map::new();
        for (_, payload) in projection.auxiliary() {
            match payload {
                store::AuxiliaryRecordedPayload::Legacy { value, .. } => {
                    if let Some(fields) = value.as_object() {
                        auxiliary.extend(fields.clone());
                    }
                }
                store::AuxiliaryRecordedPayload::EnvSnapshot(snapshot) => {
                    auxiliary
                        .entry("env_snapshots")
                        .or_insert(serde_json::json!([]))
                        .as_array_mut()
                        .context("invalid environment history")?
                        .push(serde_json::to_value(snapshot)?);
                }
                store::AuxiliaryRecordedPayload::MemoryInjection(injection) => {
                    auxiliary
                        .entry("memory_injections")
                        .or_insert(serde_json::json!([]))
                        .as_array_mut()
                        .context("invalid memory history")?
                        .push(serde_json::to_value(injection)?);
                }
                store::AuxiliaryRecordedPayload::ReplayEvent { value, .. } => {
                    auxiliary
                        .entry("replay_events")
                        .or_insert(serde_json::json!([]))
                        .as_array_mut()
                        .context("invalid replay history")?
                        .push(value.clone());
                }
            }
        }
        for key in [
            "env_snapshots",
            "memory_injections",
            "replay_events",
            "pruned_tool_results",
            "stream_rule_ledger",
            "compaction",
            "is_debug",
        ] {
            if let Some(value) = auxiliary.get(key) {
                object.insert(key.into(), value.clone());
            }
        }
        // Historical process identity is inert; only this host's live registry owns execution.
        object.insert("status".into(), serde_json::json!(super::SessionStatus::Closed));
        object.insert("last_pid".into(), serde_json::Value::Null);
        object.insert("last_active_at".into(), serde_json::Value::Null);
        let mut session: Self = serde_json::from_value(value)?;
        if let Some((_, payload)) = projection.compaction() {
            session.restore_event_compaction(
                payload,
                (
                    projection.messages().len() - projection.active_messages().len(),
                    projection.messages().len(),
                ),
            );
        }
        let binding = session.restore_local_runtime(&paths, &id)?;
        let log = super::event_store::read_log_to(&paths, &id, scanned)?;
        *session.event_state = EventState {
            source_metadata: Some(Arc::new(projection.metadata().clone())),
            local_binding: Some(Box::new(super::event_wire::LocalRuntime::capture(&session))),
            confirmed_binding: binding.journal().cloned().map(Box::new),
            external_source: external_source.map(Box::new),
            paths: Some(paths.clone()),
            bound_id: Some(id.as_str().to_owned()),
            head: Some(projection.head().clone()),
            source_hash: log.as_ref().map(|log| log.digest.hex()),
            log: log.map(Box::new),
            active_start: projection.messages().len() - projection.active_messages().len(),
            tools,
            explicit_head: super::event_store::explicit_selection(&paths, &id)?,
            compaction_executable: projection.compaction().is_some(),
            prefix_usage: Some(Box::new(super::aggregate_usage(
                projection
                    .messages()
                    .iter()
                    .take(projection.messages().len() - projection.active_messages().len())
                    .map(|m| &m.message),
                crate::protocol::TokenUsageTotals {
                    cache_prompt_tokens: Some(0),
                    ..Default::default()
                },
            ))),
            prefix_visible: projection
                .messages()
                .iter()
                .take(projection.messages().len() - projection.active_messages().len())
                .filter(|m| super::is_visible_conversation_message(&m.message))
                .count(),
            ..Default::default()
        };
        session.event_state.record_compaction(session.compaction.as_ref())?;
        session.event_state.identity = Some(Box::new(session.route_identity()));
        session.refresh_agent_model_overrides()?;
        session.backfill_prompt_title();
        let metadata = session.event_metadata()?;
        session.event_state.set_metadata(metadata);
        session.reset_persist_state(true);
        session.reset_provider_messages_cache();
        session.mark_memory_profile_dirty();
        session.event_state.auxiliary_digest = Some(store::sha256_hex(
            store::canonical_json(&session.auxiliary_value())?.as_bytes(),
        ));
        // The owner writes this record itself, and one made here for a log that
        // grew meanwhile would pass off the older head as the newest.
        let as_read = match &session.event_state.log {
            Some(log) => !owned_elsewhere && !resumes_once && log.is_current(&paths, &id)?,
            None => false,
        };
        if as_read && let Err(error) = super::event_cache::publish(&session) {
            crate::logging::warn(&format!("Session auxiliary cache not published: {error}"));
        }
        Ok(session)
    }
}
