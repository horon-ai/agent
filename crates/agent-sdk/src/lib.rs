//! Rust SDK for the horon-agent harness.
//!
//! The API crate (`horon-agent-harness-api`) defines the wire protocol. This crate
//! is what you actually build a client with: connect, drive sessions, stream
//! events, and get told why the connection died in a sentence a user can act
//! on.
//!
//! It is the Rust counterpart of `packages/sdk/typescript`, and deliberately mirrors it
//! capability for capability. Desktop2 is built on this crate rather than on
//! the raw protocol, so the SDK's design is exercised by a real, shipping
//! client every day rather than only by its own examples.
//!
//! ```no_run
//! use horon_agent_sdk::{ConnectOptions, HoronAgentClient, RunOptions};
//!
//! let client = HoronAgentClient::connect(ConnectOptions::default())?;
//! let session = client.create_session(None)?;
//! let turn = client.run(&session.session_id, "what is 2 + 2?", RunOptions::default())?;
//! println!("{}", turn.final_text);
//! # Ok::<(), horon_agent_sdk::Error>(())
//! ```
//!
//! `TurnResult::text` retains the whole turn, including tool narration.
//! `TurnResult::final_text` selects the last completed assistant message and
//! `TurnResult::messages` exposes all completed messages. On older bridges
//! without framing, `final_text` falls back to `text` and `messages` is empty.
//! Reasoning interleaved between text chunks does not split a message.
//! Streaming consumers should correlate `TextDelta`, `TextDone`, and
//! `TextReplace` by their optional message id. An empty replacement retracts
//! text, including messages completed before a provider retry. Wait for
//! `TurnDone` before publishing an irreversible final answer. These ids are
//! connection-local stream correlators, not persisted transcript ids.
//!
//! # Full system prompt override
//!
//! ```no_run
//! use horon_agent_sdk::{ConnectOptions, CreateSessionOptions, HoronAgentClient};
//!
//! let client = HoronAgentClient::connect(ConnectOptions::default())?;
//! let session = client.create_session_with_options(CreateSessionOptions {
//!     working_dir: Some("/path/to/project".into()),
//!     system_prompt: Some("You are a concise code reviewer.".into()),
//!     ..CreateSessionOptions::default()
//! })?;
//! # Ok::<(), horon_agent_sdk::Error>(())
//! ```
//!
//! `system_prompt` replaces the **entire assembled system prompt**, not just the
//! base prompt. Default instructions and assembled instruction/context additions
//! are not appended. The override is immutable after session creation and is
//! persisted by the runtime for resume. `None` preserves normal prompt assembly,
//! while `Some(String::new())` explicitly selects an empty system prompt.
//! Existing `create_session(working_dir)` calls retain their normal behavior.
//!
//! # Session tool control
//!
//! Tool configuration is memory-only. Reconfigure after reconnecting, daemon
//! restart, session resume, or fork, before starting the next turn.
//! Custom tools run in your application,
//! not in the SDK: subscribe before sending the message, validate each call's
//! input, and return a result using the call id. Do not use blocking `run()` on
//! the same thread unless its `RunOptions::on_event` callback handles tool calls
//! (a cloned client can submit results from that callback).
//!
//! ```no_run
//! use horon_agent_sdk::{ApiEvent, ConnectOptions, HoronAgentClient, SessionToolDefinition,
//!                 ToolConfiguration};
//! use serde_json::json;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let client = HoronAgentClient::connect(ConnectOptions::default())?;
//! if !client.supports("session_tools") {
//!     return Err("This harness does not support session tools".into());
//! }
//! let session = client.create_session(None)?;
//! let id = &session.session_id;
//! client.configure_tools(id, ToolConfiguration {
//!     enabled: Some(vec!["greet".into()]),
//!     disabled: vec![],
//!     custom: vec![SessionToolDefinition {
//!         name: "greet".into(),
//!         description: "Greet a person by name".into(),
//!         parameters: serde_json::from_value(json!({
//!             "type": "object", "properties": {"name": {"type": "string"}},
//!             "required": ["name"], "additionalProperties": false
//!         }))?,
//!     }],
//! })?;
//! println!("Available tools: {:?}", client.list_tools(id)?);
//! let events = client.events(Some(id));
//! client.send_message(id, "Use greet to say hello to Ada", vec![], None)?;
//! let mut completed = false;
//! while let Some(event) = events.next() {
//!     match event {
//!         ApiEvent::ToolCall { session_id, call_id, name, input } => {
//!             let (output, error) = match (name.as_str(), input["name"].as_str()) {
//!                 ("greet", Some(person)) => (format!("Hello, {person}!"), None),
//!                 _ => (String::new(), Some("Unknown tool or invalid input".into())),
//!             };
//!             client.submit_tool_result(&session_id, &call_id, &output, error)?;
//!         }
//!         ApiEvent::TextDelta { text, .. } => print!("{text}"),
//!         ApiEvent::TurnDone { .. } => { completed = true; break; }
//!         ApiEvent::Error { code, message, .. } => {
//!             return Err(format!("{code:?}: {message}").into());
//!         }
//!         _ => {}
//!     }
//! }
//! if !completed { return Err("Harness disconnected before the turn finished".into()); }
//! # Ok(())
//! # }
//! ```
//!
//! Connect to a remote user's persistent harness through system OpenSSH:
//! ```no_run
//! use horon_agent_sdk::{HoronAgentClient, SshConnectOptions};
//! let client = HoronAgentClient::connect_ssh(SshConnectOptions::new("my-ssh-alias"))?;
//! let sessions = client.list_sessions()?;
//! # Ok::<(), horon_agent_sdk::Error>(())
//! ```
//! This uses existing SSH config, keys, agent, and known_hosts. Verify new host
//! keys with SSH before connecting. The remote needs a release supporting
//! `horon-agent api --stdio`, which is never installed or updated by this SDK. A POSIX
//! remote shell is required. Dropping the final client clone kills and reaps its
//! SSH child, not the remote shared daemon. `connect_timeout` bounds startup and
//! hello independently of the ordinary request timeout.
//!
//! # Web search
//!
//! The built-in `web_search` tool searches locally with the engines configured
//! under `[websearch]` in `config.toml`; it needs no SDK code. The session tool
//! policy governs it like any tool. A custom tool named `web_search`, or the
//! old name `websearch`, replaces it and is always called through your
//! application. `enabled` and `disabled` accept the old name too.
//!
//! # A2UI v1.0 surfaces
//!
//! A2UI support (`a2ui_v1`, protocol v1.32) is opt-in per connection and per
//! session. Leaving `a2ui` as `None` in [`ConnectOptions`], [`CreateSessionOptions`],
//! and [`AttachSessionOptions`] keeps the default tool catalog and prompt cache
//! unchanged, and the SDK suppresses unnegotiated `a2ui_envelope` frames.
//!
//! ```no_run
//! use horon_agent_sdk::{
//!     A2UI_BASIC_CATALOG_V1_0, A2UI_VERSION_V1_0, A2uiSessionCapabilities,
//!     ConnectOptions, CreateSessionOptions, HoronAgentClient, RunOptions,
//! };
//! use serde_json::json;
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let caps = A2uiSessionCapabilities {
//!     version: A2UI_VERSION_V1_0.to_string(),
//!     supported_catalog_ids: vec![A2UI_BASIC_CATALOG_V1_0.to_string()],
//!     accepts_inline_catalogs: false,
//! };
//! let client = HoronAgentClient::connect(ConnectOptions {
//!     a2ui: Some(caps.clone()),
//!     ..ConnectOptions::default()
//! })?;
//! let session = client.create_session_with_options(CreateSessionOptions {
//!     a2ui: Some(caps),
//!     ..CreateSessionOptions::default()
//! })?;
//! let turn = client.run(&session.session_id, "Render a confirmation card", RunOptions::default())?;
//! println!("received {} A2UI envelopes", turn.a2ui_envelopes.len());
//! client.send_a2ui_event(
//!     &session.session_id,
//!     json!({ "version": "1.0", "action": { "name": "confirm", "surfaceId": "main", "sourceComponentId": "confirm_btn" } }),
//!     None,
//! )?;
//! # Ok(())
//! # }
//! ```

mod a2ui;
mod cancellable_work;
mod client;
pub mod collections;
mod connect_options;
mod consult;
mod continuation;
pub use continuation::CONTINUATION_REMINDER;
mod diagnostics;
mod effective_settings;
mod errors;
mod export;
mod handoff;
mod launch;
mod launch_hosted;
mod message_modes;
pub mod process;
mod reports;
mod runtime_probe;
mod ssh;
mod structured;
mod todo_client;
pub mod turn_retry;
pub mod worktrees;

#[cfg(test)]
#[path = "sdk_tests/parity.rs"]
mod parity_tests;

pub use a2ui::{A2uiEnvelopeEvent, AttachSessionOptions};
pub use client::{
    AssistantTextMessage, ConnectOptions, CreateSessionOptions, EventStream, FileContent, FileStatus,
    GlobalEventStream, GlobalEventsOptions, HoronAgentClient, RunOptions, RuntimeInfo, SearchTextOptions, ToolCall,
    Transport, TurnResult, UnixTransport, Usage,
};
pub use diagnostics::{SocketState, Stage, describe_disconnect, explain, human_duration};
pub use errors::{Error, ErrorKind, Result};
pub use horon_agent_harness_api::{
    HandoffCompaction, RuntimeControlOutcome, RuntimeControlReceipt, RuntimeJournalSummary, RuntimeMonitorSummary,
    RuntimeQueueSummary, RuntimeReceiptSummary, RuntimeRunSummary, RuntimeStateSummary, RuntimeStopSummary,
    SessionEditStats, SessionSnapshot, SnapshotMarkerInfo, ToolVerdict, enrich_sessions_from_edit_stats,
    enrich_sessions_from_local_edit_stats, enrich_sessions_from_local_swarm_state, enrich_sessions_from_swarm_state,
};
/// Auto-poke and todo quality-gate policy, identical to the TUI's. Fetch a
/// snapshot with [`HoronAgentClient::todo_state`], run
/// [`todo::FollowUpPolicy::decide`] at turn end, send the follow-up, and apply
/// its effects with [`HoronAgentClient::ack_todo_follow_up`].
pub use horon_agent_todo_policy as todo;
pub use launch::{
    LaunchOptions, LaunchedInstance, WakeMode, ensure_runtime, inherit_credentials, launch_instance, socket_accepts,
    user_app_config_dir, user_horon_agent_home, wait_for_socket,
};
pub use launch_hosted::{
    HostedLaunchOptions, HostedTenantPaths, delete_hosted_instance, launch_hosted_instance, stop_hosted_instance,
    tenant_paths,
};
pub use reports::UsageReport;
pub use runtime_probe::local_runtime_dead;
pub use ssh::SshConnectOptions;
#[cfg(unix)]
pub use ssh::{SharedSshTransport, WeakSharedSshTransport};
pub use structured::{
    RunStructuredError, RunStructuredOptions, StructuredEventCallback, StructuredOutputAttempt, StructuredOutputError,
    StructuredOutputSchema, StructuredSchemaError, StructuredTurnResult, StructuredValidationIssue,
};
pub use todo_client::TodoEdit;
pub use turn_retry::{FailureKind, RetryDecision, RetryPolicy, TurnRetry, classify_failure};

/// Filesystem primitives for a file the client owns, re-exported from the
/// platform crate so a terminal client needs one dependency, not two.
///
/// The platform adapters pick the syscall: POSIX modes on Unix, an owner-only
/// DACL on Windows, with no `cfg` branch in the caller.
pub mod private_fs {
    pub use horon_agent_platform::fs::{
        harden_credential_open, is_private_file, mode_bits, set_file_permissions_owner_only,
        set_permissions_owner_only_file,
    };
}

/// Detect the host OS native IANA timezone identifier without spawning a
/// subprocess, re-exported from the platform crate so `horon-tui` keeps its
/// minimal workspace dependency surface.
pub fn system_timezone() -> Option<String> {
    horon_agent_platform::system_timezone()
}

/// The daemon's reasoning markup, re-exported so a client reads a stored
/// transcript back with the same helpers the daemon wrote it with.
///
/// Persisted reasoning is re-rendered as the dim+italic markdown the live
/// stream used; [`reasoning_line_content`] recovers the original line.
pub mod transcript_text {
    pub use horon_agent_base::session::{reasoning_line_content, reasoning_line_markup, split_rendered_reasoning};
}

/// The protocol types, re-exported so a client needs one dependency, not two.
pub use horon_agent_harness_api as api;
pub use horon_agent_harness_api::{
    A2UI_BASIC_CATALOG_V1_0, A2UI_MIME_TYPE, A2UI_URI_SCHEME, A2UI_VERSION_V0_9, A2UI_VERSION_V1_0,
    A2uiSessionCapabilities, ApiEvent, ApiRequest, AskSelection, BackgroundWorkItem, CanonicalEventRecord,
    CanonicalRecordRef, EffectiveSetting, HistoryMessage, MessageModes, ModelRouteInfo, PayloadRef, PermissionDecision,
    RenderedImage, RenderedImageAnchor, RenderedImageSource, ResponseStats, SessionBlobChunk, SessionBlobStatus,
    SessionEventPage, SessionHeads, SessionHistoryPage, SessionImportResult, SessionInfo, SessionRecordBlobStatus,
    SessionToolDefinition, StoreErrorDetail, TextMatch, ToolConfiguration, TurnStopReason, api_socket_path,
};
pub use horon_agent_harness_api::{ModelUsage, RuntimeCommand, RuntimeCommandOutput, compare_model_usage};

/// Non-secret memory tuning grammar shared with the daemon.
pub use horon_agent_base::memory_settings::{MEMORY_SETTINGS, MemorySettingKind};
