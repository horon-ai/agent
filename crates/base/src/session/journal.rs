use horon_agent_time::Timestamp;
use serde::{Deserialize, Serialize};

#[cfg(test)]
use super::{EnvSnapshot, StoredMemoryInjection, StoredMessage, StoredReplayEvent};
use super::{SessionImproveMode, SessionStatus, StoredCompactionState};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(super) struct SessionJournalMeta {
    pub(super) parent_id: Option<String>,
    pub(super) title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) custom_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) system_prompt: Option<String>,
    pub(super) updated_at: Timestamp,
    pub(super) compaction: Option<StoredCompactionState>,
    pub(super) provider_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) cache_root_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) model_usage_turn_id: Option<String>,
    pub(super) provider_key: Option<String>,
    /// Legacy native plugin backend id; accepted for old journals and ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) plugin_id: Option<String>,
    pub(super) model: Option<String>,
    #[serde(default)]
    pub(super) reasoning_effort: Option<String>,
    #[serde(default)]
    pub(super) reasoning_effort_pinned: bool,
    pub(super) subagent_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) model_preset: Option<String>,
    #[serde(default)]
    pub(super) agent_model_overrides: super::AgentModelOverrides,
    pub(super) improve_mode: Option<SessionImproveMode>,
    pub(super) autoreview_enabled: Option<bool>,
    pub(super) autojudge_enabled: Option<bool>,
    pub(super) working_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) memory_off_ranges: Vec<horon_agent_session_store::MemoryOffRange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) working_dir_epochs: Vec<horon_agent_session_store::WorkingDirEpoch>,
    pub(super) short_name: Option<String>,
    pub(super) status: SessionStatus,
    pub(super) last_pid: Option<u32>,
    pub(super) last_active_at: Option<Timestamp>,
    pub(super) is_debug: bool,
    pub(super) saved: bool,
    pub(super) save_label: Option<String>,
}

#[cfg(test)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct SessionJournalEntry {
    pub(super) meta: SessionJournalMeta,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) append_messages: Vec<StoredMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) append_env_snapshots: Vec<EnvSnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) append_memory_injections: Vec<StoredMemoryInjection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) append_replay_events: Vec<StoredReplayEvent>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum PersistVectorMode {
    #[default]
    Clean,
    Append,
    Full,
}

#[derive(Debug, Clone, Default)]
pub(super) struct SessionPersistState {
    pub(super) snapshot_exists: bool,
    pub(super) messages_len: usize,
    pub(super) messages_mode: PersistVectorMode,
    pub(super) env_snapshots_mode: PersistVectorMode,
    pub(super) memory_injections_mode: PersistVectorMode,
    pub(super) replay_events_mode: PersistVectorMode,
    /// Set on remote-client stubs whose transcript was never loaded or was
    /// stripped. The server owns that transcript, so a snapshot written from
    /// the stub would replace it with nothing. Survives `reset_persist_state`.
    pub(super) transcript_stripped: bool,
}

/// Identity of the inputs the cached provider projection was built from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ProviderMessagesCacheKey {
    pub(super) revision: u64,
    pub(super) message_len: usize,
    pub(super) route_digest: u64,
    pub(super) compaction_generation: u64,
    pub(super) strip_images: bool,
    pub(super) image_budget: Option<usize>,
}

impl ProviderMessagesCacheKey {
    /// Stable 64-bit fingerprint of every key component.
    pub(super) fn digest(&self) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut feed = |value: u64| {
            hash ^= value;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        };
        feed(self.revision);
        feed(self.message_len as u64);
        feed(self.route_digest);
        feed(self.compaction_generation);
        feed(u64::from(self.strip_images));
        feed(self.image_budget.map_or(u64::MAX, |budget| budget as u64));
        hash
    }
}

/// Cached provider-facing transcript projection, boxed lazily on first use so
/// idle sessions allocate zero cache state.
#[derive(Debug, Clone, Default)]
pub(super) struct ProviderMessagesCache {
    pub(super) messages: Vec<crate::message::Message>,
    pub(super) source_len: usize,
    pub(super) mode: PersistVectorMode,
    pub(super) key: ProviderMessagesCacheKey,
}
