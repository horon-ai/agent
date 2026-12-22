//! The payload of a history reply.

use super::*;

/// Everything a client needs to draw a session it just attached to.
///
/// Its own type behind a box because it is several times the size of any other
/// event, and a channel reserves room for the largest event in every slot.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionHistory {
    pub id: u64,
    pub session_id: String,
    pub messages: Vec<HistoryMessage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<horon_agent_session_types::RenderedImage>,
    /// Provider name (e.g. "anthropic", "openai")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_name: Option<String>,
    /// Model name (e.g. "claude-sonnet-4-20250514")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_model: Option<String>,
    /// Available models for this provider
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_models: Vec<String>,
    /// Route metadata for available models
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_model_routes: Vec<horon_agent_provider_core::ModelRoute>,
    /// Connected MCP server names
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<String>,
    /// Available skill names
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    /// Total session token usage (input, output)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<(u64, u64)>,
    /// Detailed persisted token usage totals for diagnostics and cache stats.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_usage_totals: Option<TokenUsageTotals>,
    /// All session IDs on the server
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub all_sessions: Vec<String>,
    /// Number of connected clients
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_count: Option<usize>,
    /// Server binary version string (e.g. "v0.1.123 (abc1234)")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    /// Server name for multi-server support (e.g. "blazing")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    /// Server icon for display (e.g. "🔥")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_icon: Option<String>,
    /// Whether a newer server binary is available on disk
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_has_update: Option<bool>,
    /// Whether the session was interrupted mid-generation (crashed/disconnected while processing)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was_interrupted: Option<bool>,
    /// Server-owned reload recovery directive for this session, if a reconnect should continue automatically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reload_recovery: Option<ReloadRecoverySnapshot>,
    /// Last observed actual connection type for this session (e.g. websocket, https/sse)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_type: Option<String>,
    /// Last observed provider-supplied status detail for this session.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_detail: Option<String>,
    /// Upstream provider (e.g., which provider OpenRouter routed to, or calculated preference)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream_provider: Option<String>,
    /// Server-resolved billing credential for this session: `Oauth`
    /// (subscription) vs `ApiKey` (cost-based), or `None` when the active
    /// provider has no OAuth-vs-API-key distinction. Lets remote clients
    /// render usage/billing without re-deriving it from the provider name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_credential: Option<horon_agent_provider_core::ResolvedCredential>,
    /// Reasoning effort for providers that expose it
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// Service tier override for OpenAI models
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    /// Session-scoped preferred model for subagents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subagent_model: Option<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub agent_model_overrides: std::collections::BTreeMap<String, String>,
    /// Session-scoped automatic review toggle.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub autoreview_enabled: Option<bool>,
    /// Session-scoped automatic judge toggle.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub autojudge_enabled: Option<bool>,
    /// Active compaction mode for this session
    #[serde(default)]
    pub compaction_mode: horon_agent_config_types::CompactionMode,
    /// Current live processing state for this session, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<SessionActivitySnapshot>,
    /// ACP protocol version this connection subscribed with, echoed only
    /// to that connection. `Some(2)` tells a v2 adapter the daemon serves
    /// its protocol; absent means an older daemon that ignores the
    /// subscribe's `protocol_version` and may never send v2-only events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_protocol_version: Option<u32>,
}
