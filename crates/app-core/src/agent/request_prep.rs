//! Shared request-snapshot preparation and KV-cache signature construction for
//! blocking and streaming turn loops.

use super::prompt_snapshot::EagerToolsSignature;
use super::stable_hash::{hash_cache_relevant_messages, stable_hash_and_json_len, stable_hash_str, stable_json_len};
use super::{Agent, join_request_messages, record_request_extra_clone};
use crate::compaction::CompactionEvent;
use crate::message::{Message, ToolDefinition};
use crate::protocol::ServerEvent;
use anyhow::Result;
use std::sync::Arc;

/// Snapshot captured at the head of a provider request before mode-specific
/// reminders (turn context, memory injection, batch nudge) are appended.
pub(super) struct RequestSnapshot {
    pub(super) tools: Arc<[ToolDefinition]>,
    pub(super) split_prompt: crate::prompt::SplitSystemPrompt,
    pub(super) messages: Arc<[Message]>,
    pub(super) memory_pending: Option<crate::memory::PendingMemory>,
}

/// Outbound request buffers held only until the provider opens its response
/// stream, then dropped together via [`Self::into_stream_state`].
pub(super) struct PreparedRequest {
    tools: Arc<[ToolDefinition]>,
    split_prompt: crate::prompt::SplitSystemPrompt,
    messages: Arc<[Message]>,
    _memory_pending: Option<crate::memory::PendingMemory>,
    request_suffix: Vec<Message>,
    persisted_suffix_len: usize,
    joined_request: Option<Vec<Message>>,
    stamped: Option<Vec<Message>>,
    outbound: Option<Vec<Message>>,
    prompt_has_recent_tool_result: bool,
}

impl PreparedRequest {
    pub(super) fn send_messages(&self) -> &[Message] {
        self.outbound
            .as_deref()
            .or(self.stamped.as_deref())
            .or(self.joined_request.as_deref())
            .unwrap_or(&self.messages)
    }

    pub(super) fn tools(&self) -> &Arc<[ToolDefinition]> {
        &self.tools
    }

    pub(super) fn static_system_prompt(&self) -> &str {
        &self.split_prompt.static_part
    }

    /// Build the KV-cache request event from the stamped/borrowed prefix and
    /// cached eager-tool signature without re-cloning or re-serializing tools.
    pub(super) fn kv_cache_event(&self, agent: &Agent) -> ServerEvent {
        let signature_base: &[Message] = match self.stamped.as_deref() {
            Some(stamped) => &stamped[..self.messages.len()],
            None => &self.messages,
        };
        let (persisted_suffix, ephemeral_suffix) = self.request_suffix.split_at(self.persisted_suffix_len);
        kv_cache_request_event_with_tools(
            signature_base.iter().chain(persisted_suffix),
            signature_base.len() + persisted_suffix.len(),
            agent.eager_tools_signature(&self.tools),
            &self.split_prompt.static_part,
            ephemeral_suffix,
        )
    }

    /// Release all request-only transcript copies (`outbound`, `stamped`,
    /// `joined_request`, `request_suffix`, `memory_pending`, `messages`, and
    /// `split_prompt`) once the provider stream is open.
    pub(super) fn into_stream_state(self) -> (Arc<[ToolDefinition]>, bool) {
        (self.tools, self.prompt_has_recent_tool_result)
    }
}

pub(super) fn kv_cache_request_event_with_tools<'a, I>(
    messages: I,
    message_count: usize,
    tools_sig: EagerToolsSignature,
    system_static: &str,
    ephemeral_messages: &[Message],
) -> ServerEvent
where
    I: IntoIterator<Item = &'a Message>,
{
    let (ephemeral_hash, ephemeral_chars) = if ephemeral_messages.is_empty() {
        (None, stable_json_len(ephemeral_messages))
    } else {
        let (hash, len) = stable_hash_and_json_len(ephemeral_messages);
        (Some(hash), len)
    };
    let (messages_hash, hashes, messages_json_chars, counted) = hash_cache_relevant_messages(messages, message_count);
    debug_assert_eq!(counted, message_count, "cache signature message count drifted");
    ServerEvent::KvCacheRequest {
        system_static_hash: stable_hash_str(system_static),
        tools_hash: tools_sig.hash,
        messages_hash,
        message_hashes: hashes,
        message_count: counted,
        tool_count: tools_sig.count,
        system_static_chars: system_static.chars().count(),
        tools_json_chars: tools_sig.json_chars,
        messages_json_chars,
        ephemeral_hash,
        ephemeral_chars,
        ephemeral_message_count: ephemeral_messages.len(),
    }
}

impl Agent {
    pub(super) async fn prepare_request_snapshot(
        &mut self,
        on_compaction: impl FnOnce(&CompactionEvent),
    ) -> RequestSnapshot {
        let mut tools = self.tool_definitions().await;
        let mut split_prompt = self.build_request_system_prompt(&tools);
        self.account_prompt_prefix(&split_prompt, &tools);
        self.provider
            .prewarm_with_context(&tools, &split_prompt.static_part, &self.provider_request_context())
            .await;
        let (messages, compaction_event) = self.messages_for_provider();
        if let Some(event) = compaction_event.as_ref() {
            self.cache_tracker.reset();
            self.kv_cache_monitor.reset();
            self.locked_tools = None;
            on_compaction(event);
            tools = self.tool_definitions().await;
            split_prompt = self.build_request_system_prompt(&tools);
            self.account_prompt_prefix(&split_prompt, &tools);
        }

        let memory_pending = self.prepare_turn_memory_prompt(&messages).await;
        self.record_client_cache_request(&messages);
        self.session.release_provider_messages_cache();

        RequestSnapshot {
            tools,
            split_prompt,
            messages,
            memory_pending,
        }
    }

    pub(super) async fn finalize_request(
        &self,
        snapshot: RequestSnapshot,
        request_suffix: Vec<Message>,
        persisted_suffix_len: usize,
    ) -> Result<PreparedRequest> {
        let joined_request =
            (!request_suffix.is_empty()).then(|| join_request_messages(&snapshot.messages, &request_suffix));
        if joined_request.is_some() {
            record_request_extra_clone(&snapshot.messages);
        }
        let request_base = joined_request.as_deref().unwrap_or(&snapshot.messages);
        let stamped = crate::config::config()
            .features
            .message_timestamps
            .then(|| Message::with_timestamps(request_base));
        if stamped.is_some() {
            record_request_extra_clone(request_base);
        }
        let send_messages = stamped.as_deref().unwrap_or(request_base);
        let model = self.provider_model();
        let request_context = crate::hooks::pre_request::RequestContext {
            session_id: &self.session.id,
            cwd: self.working_dir(),
            turn: super::stream_rules::user_turn_index(&self.session),
            model: &model,
            system: &snapshot.split_prompt.static_part,
        };
        let outbound = super::request_messages::project(&request_context, send_messages).await?;
        let final_messages = outbound.as_deref().unwrap_or(send_messages);
        let prompt_has_recent_tool_result = Self::messages_end_with_tool_result(final_messages);
        Ok(PreparedRequest {
            tools: snapshot.tools,
            split_prompt: snapshot.split_prompt,
            messages: snapshot.messages,
            _memory_pending: snapshot.memory_pending,
            request_suffix,
            persisted_suffix_len,
            joined_request,
            stamped,
            outbound,
            prompt_has_recent_tool_result,
        })
    }
}
