use super::*;
use crate::message::{Message, StreamEvent, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::tool::Registry;
use crate::tool::ToolOutput;
use crate::tool::{ConcurrencyClass, Tool, ToolEffects};
use async_trait::async_trait;
use tokio::sync::mpsc as tokio_mpsc;
use tokio_stream::wrappers::ReceiverStream;

#[path = "agent_tests/tool_streaming.rs"]
mod tool_streaming;

#[path = "agent_tests/session_events.rs"]
mod session_events;

#[path = "agent_tests/request_snapshot_reuse.rs"]
mod request_snapshot_reuse;

struct NativeAutoCompactionProvider;

/// Point the agent home at a throwaway directory for the test's lifetime.
///
/// Without this, session fixtures land in the operator's real home and collide
/// with whatever an earlier run left there; the store then correctly refuses a
/// canonical log beside a same-id legacy snapshot.
struct IsolatedHome {
    _home: tempfile::TempDir,
    previous: Option<std::ffi::OsString>,
}

impl IsolatedHome {
    fn new() -> Self {
        let home = tempfile::tempdir().expect("isolated agent home");
        crate::storage::create_store_dir(&home.path().join("sessions"), false).expect("create sessions dir");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        crate::config::Config::invalidate_cache();
        Self { _home: home, previous }
    }
}

impl Drop for IsolatedHome {
    fn drop(&mut self) {
        match &self.previous {
            Some(home) => crate::env::set_var("HORON_HOME", home),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::Config::invalidate_cache();
    }
}

struct BoundSavedAccountProvider;

#[async_trait]
impl Provider for BoundSavedAccountProvider {
    async fn complete(&self, _: &[Message], _: &[ToolDefinition], _: &str, _: Option<&str>) -> Result<EventStream> {
        panic!("metadata test must not send a request")
    }
    fn name(&self) -> &str {
        "OpenAI"
    }
    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self)
    }
}

#[tokio::test]
async fn saved_account_restore_mismatch_blocks_model_turn() {
    let _guard = crate::storage::lock_test_env();
    let home = tempfile::tempdir().unwrap();
    struct RestoreHome(Option<std::ffi::OsString>);
    impl Drop for RestoreHome {
        fn drop(&mut self) {
            match &self.0 {
                Some(home) => crate::env::set_var("HORON_HOME", home),
                None => crate::env::remove_var("HORON_HOME"),
            }
            crate::config::Config::invalidate_cache();
        }
    }
    let _restore = RestoreHome(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", home.path());
    crate::config::Config::invalidate_cache();
    let provider: Arc<dyn Provider> = Arc::new(NativeAutoCompactionProvider);
    let mut agent = Agent::new(provider, Registry::empty());
    agent.session.route_api_method = Some("openai-oauth@work".into());
    let error = agent.ensure_session_lease().unwrap_err().to_string();
    assert!(error.contains("Saved account 'work' could not be restored"));
    agent.session.route_api_method = None;
    agent.session.provider_key = Some("openai-oauth@personal".into());
    assert!(
        agent
            .ensure_session_lease()
            .unwrap_err()
            .to_string()
            .contains("personal")
    );
    agent.session.provider_key = Some("openai-oauth".into());
    assert!(agent.ensure_session_lease().is_ok());
}

#[path = "agent_tests/native_compaction.rs"]
mod native_compaction;

#[derive(Clone, Default)]
struct SignatureSessionProvider {
    requests: Arc<std::sync::Mutex<Vec<Vec<Message>>>>,
}

#[async_trait]
impl Provider for SignatureSessionProvider {
    async fn complete(
        &self,
        messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        let first = {
            let mut requests = self.requests.lock().unwrap();
            requests.push(messages.to_vec());
            requests.len() == 1
        };
        let mut events = vec![StreamEvent::SessionId("provider-resume-handle".into())];
        if first {
            events.extend([
                StreamEvent::ToolUseStart {
                    id: "signed-call".into(),
                    name: "provider_owned_probe".into(),
                },
                StreamEvent::ToolInputDelta("{}".into()),
                StreamEvent::ToolUseEnd,
                StreamEvent::ToolUseSignature("test-thought-signature".into()),
                StreamEvent::ToolResult {
                    tool_use_id: "signed-call".into(),
                    content: "done".into(),
                    is_error: false,
                },
            ]);
        }
        events.extend([
            StreamEvent::TextDelta("completed".into()),
            StreamEvent::MessageEnd {
                stop_reason: Some("end_turn".into()),
            },
        ]);
        Ok(Box::pin(futures::stream::iter(events.into_iter().map(Ok))))
    }

    fn name(&self) -> &str {
        "signature-session-test"
    }
    fn handles_tools_internally(&self) -> bool {
        true
    }
    fn supports_compaction(&self) -> bool {
        false
    }
    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

#[tokio::test]
async fn mpsc_preserves_signatures_and_never_rebinds_to_provider_session_id() {
    let _lock = crate::storage::lock_test_env();
    struct RestoreHome(Option<std::ffi::OsString>);
    impl Drop for RestoreHome {
        fn drop(&mut self) {
            if let Some(home) = &self.0 {
                crate::env::set_var("HORON_HOME", home);
            } else {
                crate::env::remove_var("HORON_HOME");
            }
            crate::config::Config::invalidate_cache();
        }
    }
    let home = tempfile::tempdir().unwrap();
    let _restore = RestoreHome(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", home.path());
    crate::config::Config::invalidate_cache();
    let provider = Arc::new(SignatureSessionProvider::default());
    let mut agent = Agent::new(provider.clone(), Registry::empty());
    let horon_agent_id = agent.session_id().to_string();
    for prompt in ["first turn", "second turn"] {
        agent.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: prompt.into(),
                cache_control: None,
            }],
        );
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        agent.run_turn_streaming_mpsc(tx).await.unwrap();
        while let Ok(event) = rx.try_recv() {
            if let ServerEvent::SessionId { session_id } = event {
                assert_eq!(
                    session_id, horon_agent_id,
                    "provider handle must not replace horon-agent identity"
                );
            }
        }
    }
    assert_eq!(agent.session_id(), horon_agent_id);
    let saved = Session::load(&horon_agent_id).unwrap();
    assert_eq!(saved.provider_session_id.as_deref(), Some("provider-resume-handle"));
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].iter().flat_map(|message| &message.content).any(|block| matches!(
        block, ContentBlock::ToolUse { thought_signature: Some(signature), .. } if signature == "test-thought-signature"
    )), "second request must replay the persisted signature");
    let saved_json = serde_json::to_value(&saved).unwrap();
    assert!(saved_json.to_string().contains("test-thought-signature"));
}

fn content_text(content: &[ContentBlock]) -> &str {
    match content.first() {
        Some(ContentBlock::Text { text, .. }) => text,
        _ => "",
    }
}
fn message_text(message: &Message) -> &str {
    content_text(&message.content)
}

#[test]
fn stale_agent_drop_preserves_successor_session_tool_policy() {
    let provider: Arc<dyn Provider> = Arc::new(NativeAutoCompactionProvider);
    let first_session = Session::create(None, None);
    let session_id = first_session.id.clone();
    let first = Agent::new_with_session(
        provider.clone(),
        Registry::empty(),
        first_session,
        Some(HashSet::from(["bash".to_string()])),
    );
    let mut successor_session = Session::create(None, None);
    successor_session.id.clone_from(&session_id);
    let successor = Agent::new_with_session(
        provider,
        Registry::empty(),
        successor_session,
        Some(HashSet::from(["read".to_string()])),
    );

    drop(first);

    assert_eq!(
        crate::tool::session_tool_policy_allows_tool_for_test(&session_id, "read"),
        Some(true),
        "a stale Agent must not remove its active successor's policy"
    );
    assert_eq!(
        crate::tool::session_tool_policy_allows_tool_for_test(&session_id, "bash"),
        Some(false),
        "the surviving entry must be the successor's configured policy"
    );
    drop(successor);
    assert_eq!(
        crate::tool::session_tool_policy_allows_tool_for_test(&session_id, "read"),
        None
    );
}

#[async_trait]
impl Provider for NativeAutoCompactionProvider {
    fn active_resolved_credential(&self) -> Option<horon_agent_provider_core::ResolvedCredential> {
        // Scripted runtime identity, never a real credential or provider request.
        Some(horon_agent_provider_core::ResolvedCredential::ApiKey)
    }

    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        let (_tx, rx) = tokio_mpsc::channel::<Result<StreamEvent>>(1);
        Ok(Box::pin(ReceiverStream::new(rx)))
    }

    fn name(&self) -> &str {
        "openai"
    }

    fn supports_compaction(&self) -> bool {
        true
    }

    fn uses_horon_agent_compaction(&self) -> bool {
        false
    }

    fn context_window(&self) -> usize {
        // Match a real [OI] provider window so fixtures exercise realistic
        // compaction budgets instead of an artificial overflow.
        200_000
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self)
    }

    async fn complete_simple(&self, _prompt: &str, _system: &str) -> Result<String> {
        // The compaction summarizer parses a structured JSON artifact; the
        // fixture marker lives in the rendered goal.
        Ok(r#"{"goal":"manual summary from native-auto provider","next_action":"continue"}"#.to_string())
    }

    async fn complete_simple_with_usage(
        &self,
        prompt: &str,
        system: &str,
    ) -> Result<(String, horon_agent_provider_core::SimpleCompletionUsage)> {
        Ok((
            self.complete_simple(prompt, system).await?,
            horon_agent_provider_core::SimpleCompletionUsage::default(),
        ))
    }
}

#[tokio::test]
async fn run_turn_streaming_mpsc_emits_native_compaction_for_client_cache_reset() {
    let _guard = crate::storage::lock_test_env();
    let _home = IsolatedHome::new();
    let mut agent = native_compaction::agent_with_history("enc_native_test").await;
    let prefix_len = agent.session.active_context().len();
    agent.add_message(Role::User, Message::user("compact this").content);
    agent.add_message(
        Role::User,
        Message::user("<system-reminder>turn context</system-reminder>").content,
    );

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    agent.run_turn_streaming_mpsc(tx).await.unwrap();

    let mut notices = 0;
    while let Ok(event) = rx.try_recv() {
        if let ServerEvent::Compaction {
            trigger,
            pre_tokens,
            messages_compacted,
            ..
        } = event
        {
            assert_eq!(trigger, "openai_native");
            assert_eq!(
                pre_tokens,
                Some(80_000),
                "remote compaction must forward the provider's pre-compaction count"
            );
            assert_eq!(messages_compacted, Some(prefix_len));
            notices += 1;
        }
    }
    assert_eq!(notices, 1, "reset the client cache once per applied window");
    let resumed = Session::load(agent.session_id()).unwrap();
    assert_eq!(resumed.active_context()[0].content_preview(), "compact this");
    assert_eq!(resumed.active_history_offset(), prefix_len);

    // A second response for this request has no new prefix to cover.
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    agent.run_turn_streaming_mpsc(tx).await.unwrap();
    while let Ok(event) = rx.try_recv() {
        assert!(!matches!(event, ServerEvent::Compaction { .. }));
    }
    assert_eq!(
        Session::load(agent.session_id()).unwrap().active_history_offset(),
        prefix_len
    );
}

/// A retained window: the server keeps a message and a reasoning item
/// alongside the compaction item, in that order.
fn retained_native_window() -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "output_text", "text": "retained answer" }],
        }),
        serde_json::json!({
            "type": "compaction",
            "id": "cmp_retained",
            "encrypted_content": "enc_retained",
        }),
        serde_json::json!({
            "type": "reasoning",
            "id": "rs_retained",
            "summary": [],
            "encrypted_content": "enc_reasoning_retained",
        }),
    ]
}

fn native_block_of(messages: &[Message]) -> Option<&ContentBlock> {
    messages
        .iter()
        .flat_map(|message| message.content.iter())
        .find(|block| matches!(block, ContentBlock::OpenAICompaction { .. }))
}

#[tokio::test]
async fn native_compaction_window_survives_save_resume_and_retransmit() {
    let provider: Arc<dyn Provider> = Arc::new(NativeAutoCompactionProvider);
    let registry = Registry::new(provider.clone()).await;
    let _guard = crate::storage::lock_test_env();
    let mut agent = Agent::new(provider.clone(), registry.clone());

    agent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "originals before compaction".to_string(),
            cache_control: None,
        }],
    );
    agent.add_message(
        Role::Assistant,
        vec![ContentBlock::Text {
            text: "reply before compaction".to_string(),
            cache_control: None,
        }],
    );

    let window = retained_native_window();
    let expected_json: Vec<String> = window.iter().map(|item| item.to_string()).collect();
    // The boundary must leave the latest user intent active, so only the first
    // message is covered.
    agent
        .apply_openai_native_compaction_window(window.clone(), 1)
        .expect("persist the retained window");

    let state = agent
        .session
        .compaction
        .as_ref()
        .expect("native compaction must be persisted");
    assert_eq!(
        state.native_window, window,
        "the whole ordered window is stored, not just encrypted_content"
    );
    assert_eq!(state.native_encrypted_content(), Some("enc_retained"));

    // Retransmit before the restart: every item, in order, byte for byte.
    let (messages, _) = agent.messages_for_provider();
    let Some(ContentBlock::OpenAICompaction { window, .. }) = native_block_of(&messages) else {
        panic!("expected the native window in the provider request");
    };
    assert_eq!(
        window.iter().map(|item| item.to_string()).collect::<Vec<_>>(),
        expected_json
    );

    // Restart: persist, reload from the event store, and re-send.
    let session_id = agent.session_id().to_string();
    agent.session.save().expect("session saves");
    let resumed = Session::load(&session_id).expect("session reloads");
    let resumed_state = resumed
        .compaction
        .as_ref()
        .expect("resume restores the compaction state");
    assert_eq!(
        resumed_state.native_window,
        window.clone(),
        "the window survives save/resume byte for byte and in order"
    );

    let mut resumed_agent = Agent::new_with_session(provider, registry, resumed, None);
    let (resumed_messages, _) = resumed_agent.messages_for_provider();
    let Some(ContentBlock::OpenAICompaction { window, .. }) = native_block_of(&resumed_messages) else {
        panic!("expected the restored native window to be retransmitted");
    };
    assert_eq!(
        window.iter().map(|item| item.to_string()).collect::<Vec<_>>(),
        expected_json,
        "retransmit after resume preserves order and bytes"
    );
    let joined = resumed_messages
        .iter()
        .flat_map(|message| message.content.iter())
        .filter_map(|block| match block {
            ContentBlock::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !joined.contains("originals before compaction"),
        "the compacted prefix must stay compacted after resume"
    );
}

// ── InterruptSignal tests ────────────────────────────────────────────────

#[tokio::test]
async fn memory_guidance_is_the_consolidation_summary_only() {
    let _guard = crate::storage::lock_test_env();
    struct RestoreMemoryHome(Option<std::ffi::OsString>);
    impl Drop for RestoreMemoryHome {
        fn drop(&mut self) {
            crate::memory::clear_all_pending_memory();
            match &self.0 {
                Some(home) => crate::env::set_var("HORON_HOME", home),
                None => crate::env::remove_var("HORON_HOME"),
            }
            crate::config::Config::invalidate_cache();
        }
    }
    let home = tempfile::tempdir().expect("isolated memory home");
    let _restore = RestoreMemoryHome(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", home.path());
    // One stored memory is enough to run a pass; the shipped default is twenty.
    let config_path = crate::config::Config::path().expect("config path");
    std::fs::create_dir_all(config_path.parent().expect("config parent")).expect("config dir");
    std::fs::write(&config_path, "[agents]\nmemory_consolidation_min_new = 1\n").expect("write config");
    crate::config::invalidate_config_cache();
    crate::memory::clear_all_pending_memory();

    let provider: Arc<dyn Provider> = Arc::new(NativeAutoCompactionProvider);
    let registry = Registry::new(provider.clone()).await;
    let mut agent = Agent::new(provider, registry);
    agent.memory_enabled = true;

    // A project with a stored memory but no consolidation pass yet: nothing is
    // injected, because relevance is the agent's explicit `memory` tool call.
    let project = home.path().join("project");
    std::fs::create_dir(&project).expect("isolated project");
    agent.session.working_dir = Some(project.to_string_lossy().into_owned());
    let entry = crate::memory::MemoryEntry::new(crate::memory::MemoryCategory::Fact, "remember this later");
    crate::memory::MemoryManager::new()
        .with_project_dir(&project)
        .remember_project(entry)
        .expect("persist a memory");
    assert!(
        agent
            .build_memory_prompt_nonblocking(&[Message::user("hello")])
            .is_none(),
        "a stored memory is not turned into guidance without a consolidation pass"
    );

    // Once a pass has written the summary, every fresh user turn carries it.
    let manager = crate::memory::MemoryManager::new().with_project_dir(&project);
    manager.run_consolidation();
    let (summary, _) = manager.consolidation_summary().expect("a pass writes the summary");
    let guidance = agent
        .build_memory_prompt_nonblocking(&[Message::user("hello")])
        .expect("the summary is injected on a fresh user turn");
    assert_eq!(guidance.prompt, summary);
    assert!(guidance.memory_ids.is_empty(), "a digest names no individual ids");

    crate::memory::clear_all_pending_memory();
}

#[tokio::test]
async fn mark_closed_persists_soft_interrupts_for_restore_after_reload() {
    let _guard = crate::storage::lock_test_env();
    let temp = tempfile::TempDir::new().expect("temp dir");
    let prev_home = std::env::var_os("HORON_HOME");
    crate::env::set_var("HORON_HOME", temp.path());

    let provider: Arc<dyn Provider> = Arc::new(NativeAutoCompactionProvider);
    let registry = Registry::new(provider.clone()).await;
    let mut agent = Agent::new(provider.clone(), registry.clone());
    let session_id = agent.session_id().to_string();
    agent.session.save_prepared().expect("save active session");
    agent.queue_soft_interrupt(
        "resume me after reload".to_string(),
        Vec::new(),
        true,
        SoftInterruptSource::System,
    );

    agent.mark_closed();

    let mut restored = Agent::new(provider, registry);
    restored
        .restore_session(&session_id)
        .expect("restore session with persisted interrupts");

    assert_eq!(restored.soft_interrupt_count(), 1);
    assert!(restored.has_urgent_interrupt());
    assert_eq!(
        crate::soft_interrupt_store::load(&session_id)
            .expect("store should be readable after restore")
            .len(),
        1,
        "restore is non-destructive, so the disk copy survives until a turn commits"
    );
    assert_eq!(
        restored.soft_interrupt_count(),
        1,
        "a non-destructive restore must not duplicate the message in memory"
    );

    if let Some(prev_home) = prev_home {
        crate::env::set_var("HORON_HOME", prev_home);
    } else {
        crate::env::remove_var("HORON_HOME");
    }
}

/// A trivial tool used to simulate an MCP tool registering on the registry
/// after the agent has already locked its tool snapshot.
struct FakeMcpTool {
    name: String,
}

#[async_trait]
impl crate::tool::Tool for FakeMcpTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        "fake mcp tool"
    }
    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({"type": "object"})
    }
    async fn execute(&self, _input: serde_json::Value, _ctx: crate::tool::ToolContext) -> anyhow::Result<ToolOutput> {
        Ok(ToolOutput::new("ok"))
    }
}

async fn register_fake_deferred_mcp_surface(registry: &Registry) {
    for name in ["mcp_search", "mcp_call"] {
        registry
            .register(
                name.to_string(),
                Arc::new(FakeMcpTool { name: name.to_string() }) as Arc<dyn crate::tool::Tool>,
            )
            .await;
    }
}

include!("agent_tests/retention_readiness.rs");

fn transcript_texts(agent: &Agent) -> Vec<String> {
    agent
        .session
        .active_context()
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|b| match b {
            ContentBlock::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[path = "agent_tests/deferred_tools.rs"]
mod deferred_tools;

#[path = "agent_tests/tool_tiers.rs"]
mod tool_tiers;

#[path = "agent_tests/tool_request_bytes.rs"]
mod tool_request_bytes;

#[path = "agent_tests/prompt_request_bytes.rs"]
mod prompt_request_bytes;

#[path = "agent_tests/prompt_prefix_stability.rs"]
mod prompt_prefix_stability;

#[path = "agent_tests/persona_prompt.rs"]
mod persona_prompt;

#[path = "agent_tests/tool_schema_shape.rs"]
mod tool_schema_shape;

// ---------------------------------------------------------------------------
// Doubles shared by the end-to-end tool-round tests of BOTH turn loops.
//
// `run_turn` and `run_turn_streaming_mpsc` are separate paths with separate
// test modules, but they must prove one and the same behavior: an assistant
// message that asks for two `Concurrent` calls and one `Ordered` call, with the
// test deciding which concurrent member finishes first. The provider, the
// scripted message, and the gated/sleeping tool live here once so both modules
// drive the same doubles instead of two near-copies that can drift apart.
// ---------------------------------------------------------------------------

/// Provider that replays one scripted assistant message per request and records
/// the dynamic system prompt of every request. Once the script is exhausted it
/// answers with plain text, so a turn that outlives its script ends normally.
#[derive(Clone)]
pub(super) struct SharedRoundProvider {
    rounds: Arc<std::sync::Mutex<std::collections::VecDeque<Vec<StreamEvent>>>>,
    dynamic_prompts: Arc<std::sync::Mutex<Vec<String>>>,
}

impl SharedRoundProvider {
    fn next_events(&self) -> Vec<Result<StreamEvent>> {
        match self.rounds.lock().unwrap().pop_front() {
            Some(events) => events.into_iter().map(Ok).collect(),
            None => vec![
                Ok(StreamEvent::TextDelta("done".into())),
                Ok(StreamEvent::MessageEnd {
                    stop_reason: Some("end_turn".into()),
                }),
            ],
        }
    }
}

#[async_trait]
impl Provider for SharedRoundProvider {
    async fn complete(&self, _: &[Message], _: &[ToolDefinition], _: &str, _: Option<&str>) -> Result<EventStream> {
        Ok(Box::pin(futures::stream::iter(self.next_events())))
    }

    async fn complete_split(
        &self,
        m: &[Message],
        _: &[ToolDefinition],
        _: &str,
        d: &str,
        _: Option<&str>,
    ) -> Result<EventStream> {
        self.dynamic_prompts.lock().unwrap().push(super::context_seen(m, d));
        Ok(Box::pin(futures::stream::iter(self.next_events())))
    }

    fn name(&self) -> &str {
        "shared-round-test"
    }

    fn supports_compaction(&self) -> bool {
        false
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

/// Build the shared provider plus the log of dynamic system prompts it saw.
pub(super) fn shared_round_provider(
    rounds: Vec<Vec<StreamEvent>>,
) -> (Arc<SharedRoundProvider>, Arc<std::sync::Mutex<Vec<String>>>) {
    let dynamic_prompts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let provider = Arc::new(SharedRoundProvider {
        rounds: Arc::new(std::sync::Mutex::new(rounds.into())),
        dynamic_prompts: Arc::clone(&dynamic_prompts),
    });
    (provider, dynamic_prompts)
}

/// One streamed `tool_use` block, the way a provider delivers it.
pub(super) fn shared_tool_use(id: &str, name: &str, input: &serde_json::Value) -> Vec<StreamEvent> {
    vec![
        StreamEvent::ToolUseStart {
            id: id.into(),
            name: name.into(),
        },
        StreamEvent::ToolInputDeltaFor {
            id: id.into(),
            delta: input.to_string(),
        },
        StreamEvent::ToolUseEndFor { id: id.into() },
    ]
}

/// The end of an assistant message that stopped in order to call tools.
pub(super) fn shared_round_end() -> StreamEvent {
    StreamEvent::MessageEnd {
        stop_reason: Some("tool_use".into()),
    }
}

/// The message both loops must handle: two `Concurrent` reads, then one
/// `Ordered` shell call, in that request order and in ONE assistant message.
pub(super) fn shared_mixed_round() -> Vec<StreamEvent> {
    let mut events = Vec::new();
    events.extend(shared_tool_use("call-a", "read", &serde_json::json!({ "key": "a" })));
    events.extend(shared_tool_use("call-b", "read", &serde_json::json!({ "key": "b" })));
    events.extend(shared_tool_use("call-c", "bash", &serde_json::json!({ "key": "c" })));
    events.push(shared_round_end());
    events
}

#[derive(Default)]
struct SharedGateState {
    released: std::collections::HashSet<String>,
    waiters: std::collections::HashMap<String, Arc<tokio::sync::Notify>>,
}

/// Holds named members of a round open so a test can decide who finishes first.
pub(super) struct SharedRoundGate {
    started_tx: tokio_mpsc::UnboundedSender<String>,
    finished_tx: tokio_mpsc::UnboundedSender<String>,
    state: std::sync::Mutex<SharedGateState>,
}

impl SharedRoundGate {
    pub(super) fn new() -> (
        Arc<Self>,
        tokio_mpsc::UnboundedReceiver<String>,
        tokio_mpsc::UnboundedReceiver<String>,
    ) {
        let (started_tx, started_rx) = tokio_mpsc::unbounded_channel();
        let (finished_tx, finished_rx) = tokio_mpsc::unbounded_channel();
        let gate = Arc::new(Self {
            started_tx,
            finished_tx,
            state: std::sync::Mutex::new(SharedGateState::default()),
        });
        (gate, started_rx, finished_rx)
    }

    async fn park(&self, key: &str) {
        let _ = self.started_tx.send(key.to_string());
        let notify = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            Arc::clone(
                state
                    .waiters
                    .entry(key.to_string())
                    .or_insert_with(|| Arc::new(tokio::sync::Notify::new())),
            )
        };
        let mut notified = std::pin::pin!(notify.notified());
        notified.as_mut().enable();
        let already_released = {
            let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.released.contains(key)
        };
        if !already_released {
            notified.await;
        }
        let _ = self.finished_tx.send(key.to_string());
    }

    pub(super) fn release(&self, key: &str) {
        let notify = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.released.insert(key.to_string());
            state.waiters.get(key).cloned()
        };
        if let Some(notify) = notify {
            notify.notify_waiters();
        }
    }
}

/// What a shared round tool does when it is called.
pub(super) enum SharedToolMode {
    /// Park until the test releases this key, so completion order can be made
    /// to differ from request order on purpose.
    Gate(Arc<SharedRoundGate>),
    /// Answer immediately.
    Echo,
}

/// Tool double whose concurrency class and behavior the test selects.
pub(super) struct SharedRoundTool {
    name: &'static str,
    class: ConcurrencyClass,
    mode: SharedToolMode,
    executions: Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait]
impl Tool for SharedRoundTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "shared end-to-end round test double"
    }

    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({ "type": "object" })
    }

    fn concurrency_class(&self) -> ConcurrencyClass {
        self.class
    }

    /// The round scheduler groups by declared effects, so the double reports
    /// the effects its class stands for. The trait default is a write barrier,
    /// which would serialize every call these tests mean to overlap.
    fn effects(&self) -> ToolEffects {
        match self.class {
            ConcurrencyClass::Concurrent => ToolEffects::read(),
            ConcurrencyClass::Ordered => ToolEffects::write(),
        }
    }

    async fn execute(&self, input: serde_json::Value, _: ToolContext) -> Result<ToolOutput> {
        let key = input["key"].as_str().unwrap_or_default().to_string();
        match &self.mode {
            SharedToolMode::Gate(gate) => gate.park(&key).await,
            SharedToolMode::Echo => {}
        }
        self.executions.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(ToolOutput::new(format!("{}:{}", self.name, key)))
    }
}

fn shared_tool(
    name: &'static str,
    class: ConcurrencyClass,
    mode: SharedToolMode,
    executions: Arc<std::sync::atomic::AtomicUsize>,
) -> SharedRoundTool {
    SharedRoundTool {
        name,
        class,
        mode,
        executions,
    }
}

async fn shared_registry(tools: Vec<SharedRoundTool>) -> Registry {
    let registry = Registry::empty();
    for tool in tools {
        let name = tool.name.to_string();
        registry.register(name, Arc::new(tool) as Arc<dyn Tool>).await;
    }
    registry
}

/// Everything one gated end-to-end round needs: the provider, the registry with
/// a gated `read` and an immediate `bash`, and the gate's observation channels.
pub(super) struct SharedGatedRound {
    pub(super) provider: Arc<SharedRoundProvider>,
    pub(super) registry: Registry,
    pub(super) gate: Arc<SharedRoundGate>,
    pub(super) started: tokio_mpsc::UnboundedReceiver<String>,
    pub(super) finished: tokio_mpsc::UnboundedReceiver<String>,
    pub(super) executions: Arc<std::sync::atomic::AtomicUsize>,
}

pub(super) async fn shared_gated_round(rounds: Vec<Vec<StreamEvent>>) -> SharedGatedRound {
    let (provider, _prompts) = shared_round_provider(rounds);
    let (gate, started, finished) = SharedRoundGate::new();
    let executions = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let registry = shared_registry(vec![
        shared_tool(
            "read",
            ConcurrencyClass::Concurrent,
            SharedToolMode::Gate(Arc::clone(&gate)),
            Arc::clone(&executions),
        ),
        shared_tool(
            "bash",
            ConcurrencyClass::Ordered,
            SharedToolMode::Echo,
            Arc::clone(&executions),
        ),
    ])
    .await;
    SharedGatedRound {
        provider,
        registry,
        gate,
        started,
        finished,
        executions,
    }
}

/// One line per transcript block, in stored order, for the manual-QA artifact:
/// the role, then the block kind and its tool id or a short text prefix.
pub(super) fn shared_dump_transcript(label: &str, agent: &Agent) {
    for (index, message) in agent.session.active_context().iter().enumerate() {
        for block in &message.content {
            let line = match block {
                ContentBlock::ToolUse { id, name, .. } => format!("tool_use id={id} name={name}"),
                ContentBlock::ToolResult {
                    tool_use_id, is_error, ..
                } => format!("tool_result id={tool_use_id} error={is_error:?}"),
                ContentBlock::Text { text, .. } => {
                    format!("text {:?}", crate::util::truncate_str(text.as_str(), 40))
                }
                other => format!("block {other:?}").chars().take(60).collect(),
            };
            std::println!("QA {label} message[{index}] role={:?} {line}", message.role);
        }
    }
}

/// Registry with one immediate tool, for the loop-guard stop path.
pub(super) async fn shared_echo_registry(
    name: &'static str,
    class: ConcurrencyClass,
) -> (Registry, Arc<std::sync::atomic::AtomicUsize>) {
    let executions = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let registry = shared_registry(vec![shared_tool(
        name,
        class,
        SharedToolMode::Echo,
        Arc::clone(&executions),
    )])
    .await;
    (registry, executions)
}

pub(super) async fn shared_recv_or_panic(rx: &mut tokio_mpsc::UnboundedReceiver<String>, what: &str) -> String {
    tokio::time::timeout(Duration::from_secs(30), rx.recv())
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
        .unwrap_or_else(|| panic!("gate channel closed while waiting for {what}"))
}
