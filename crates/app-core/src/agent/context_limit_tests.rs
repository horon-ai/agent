use super::*;
use crate::provider::{EventStream, Provider};
use crate::tool::Registry;
use async_trait::async_trait;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const WINDOW: usize = 200_000;
const SMALLER_WINDOW: usize = 60_000;
const MESSAGE_CHARS: usize = 4_000;
const CONTEXT_LIMIT_ERROR: &str = "prompt is too long: maximum context length exceeded";

/// Refuses the first request as too long, stating a smaller window, then answers.
struct LimitProvider {
    calls: Arc<AtomicUsize>,
    window: Arc<AtomicUsize>,
}

impl LimitProvider {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: Arc::new(AtomicUsize::new(0)),
            window: Arc::new(AtomicUsize::new(WINDOW)),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Provider for LimitProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        if self.window.swap(SMALLER_WINDOW, Ordering::SeqCst) == WINDOW {
            anyhow::bail!(CONTEXT_LIMIT_ERROR);
        }
        Ok(Box::pin(futures::stream::iter([
            Ok(crate::message::StreamEvent::TextDelta("went on".to_string())),
            Ok(crate::message::StreamEvent::MessageEnd {
                stop_reason: Some("end_turn".to_string()),
            }),
        ])))
    }

    fn name(&self) -> &str {
        "limit-scripted"
    }

    fn model(&self) -> String {
        "limit-scripted-model".to_string()
    }

    fn supports_compaction(&self) -> bool {
        true
    }

    fn uses_horon_agent_compaction(&self) -> bool {
        true
    }

    fn context_window(&self) -> usize {
        self.window.load(Ordering::SeqCst)
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self {
            calls: Arc::clone(&self.calls),
            window: Arc::clone(&self.window),
        })
    }

    async fn complete_simple(&self, _prompt: &str, _system: &str) -> Result<String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(anyhow::anyhow!("the recovery path must not call the provider"))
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

fn isolated_home() -> (std::path::PathBuf, RestoreHome) {
    use std::sync::atomic::AtomicUsize;
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let unique = COUNTER.fetch_add(1, Ordering::SeqCst);
    let home = std::env::temp_dir().join(format!("horon-context-limit-{}-{unique}", std::process::id()));
    std::fs::create_dir_all(&home).expect("home dir");
    let restore = RestoreHome(std::env::var_os("HORON_HOME"));
    crate::env::set_var("HORON_HOME", &home);
    crate::config::Config::invalidate_cache();
    (home, restore)
}

fn text_block(text: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text {
        text: text.to_string(),
        cache_control: None,
    }]
}

fn fill_history(agent: &mut Agent, count: usize) {
    for index in 0..count {
        let role = if index % 2 == 0 { Role::User } else { Role::Assistant };
        agent.add_message(role, text_block(&format!("turn {index} {}", "x".repeat(MESSAGE_CHARS))));
    }
}

fn prior_summary_state(compacted_count: usize) -> crate::session::StoredCompactionState {
    crate::session::StoredCompactionState {
        summary_text: "## Goal\nfinish the compaction recovery work".to_string(),
        openai_encrypted_content: None,
        native_route: None,
        native_window: Vec::new(),
        covers_up_to_turn: compacted_count,
        original_turn_count: compacted_count,
        compacted_count,
        structured: Some(Box::new(crate::session::StoredSummaryMetadata {
            input_tokens: Some(1_000),
            output_tokens: Some(200),
            restoration: Some(crate::session::StoredRestorationManifest {
                entries: vec![crate::session::StoredRestorationEntry {
                    path: "crates/base/src/compaction/recovery.rs".to_string(),
                    kind: "file".to_string(),
                    note: Some("recovery rules".to_string()),
                }],
                total_bytes: 30_000,
            }),
            lossy_emergency: false,
            recovery_blocked: None,
            handoff: false,
        })),
    }
}

fn seed_prior_summary(agent: &mut Agent, state: &crate::session::StoredCompactionState) {
    let messages = agent.session.provider_messages();
    let compaction = agent.registry.compaction();
    let mut manager = compaction.try_write().expect("compaction lock");
    manager.set_budget(WINDOW);
    manager.restore_persisted_state_with(state, messages);
}

#[tokio::test]
async fn context_limit_auto_recovery_surfaces_lossy_emergency_and_preserves_restoration() {
    let _lock = crate::storage::lock_test_env();
    let (_home, _restore) = isolated_home();
    let scripted = LimitProvider::new();
    let provider: Arc<dyn Provider> = scripted.clone();
    let registry = Registry::new(provider.clone()).await;
    let mut agent = Agent::new(provider, registry);
    fill_history(&mut agent, 40);
    let originals = agent.session.provider_messages().len();
    seed_prior_summary(&mut agent, &prior_summary_state(0));

    assert!(
        agent.try_auto_compact_after_context_limit(CONTEXT_LIMIT_ERROR),
        "a context-limit error with a safe suffix recovers"
    );
    assert_eq!(
        agent.session.provider_messages().len(),
        originals,
        "recovery never removes originals from the transcript"
    );
    let state = agent.session.compaction.clone().expect("the recovery is persisted");
    let meta = state.structured.as_ref().expect("structured metadata");
    assert!(
        meta.lossy_emergency,
        "the recovery is surfaced as lossy, not as a summary"
    );
    assert!(
        meta.restoration
            .as_ref()
            .is_some_and(|manifest| !manifest.entries.is_empty()),
        "the restoration manifest survives the recovery"
    );
    assert_eq!(scripted.calls(), 0, "no provider call during recovery");

    let reloaded = Session::load(agent.session_id()).expect("reload the session");
    let restored = reloaded.compaction.expect("persisted compaction state");
    assert!(
        restored.structured.as_ref().is_some_and(|meta| meta.lossy_emergency),
        "the lossy flag survives a restart"
    );
    assert_eq!(
        restored
            .structured
            .as_ref()
            .and_then(|meta| meta.restoration.as_ref())
            .map(|manifest| manifest.entries.clone()),
        meta.restoration.as_ref().map(|manifest| manifest.entries.clone()),
        "the same restoration manifest is restored after a restart"
    );
}

/// Every client of the server runs this loop. The refusal arrives before a
/// stream is open, and the turn has to go on in the window it states.
#[tokio::test]
async fn a_streamed_turn_goes_on_after_the_server_refused_its_length() {
    let _lock = crate::storage::lock_test_env();
    let (_home, _restore) = isolated_home();
    let provider: Arc<dyn Provider> = LimitProvider::new();
    let registry = Registry::new(provider.clone()).await;
    let mut agent = Agent::new(provider, registry);
    fill_history(&mut agent, 41);

    let (events, mut received) = mpsc::unbounded_channel();
    agent.run_turn_streaming_mpsc(events).await.expect("the turn goes on");

    let (mut compactions, mut window, mut answer) = (Vec::new(), None, String::new());
    while let Ok(event) = received.try_recv() {
        match event {
            ServerEvent::Compaction { trigger, .. } => compactions.push(trigger),
            ServerEvent::ModelChanged { context_window, .. } => window = context_window,
            ServerEvent::TextDelta { text, .. } => answer.push_str(&text),
            _ => {}
        }
    }
    assert_eq!(
        compactions,
        ["auto_recovery", "hard_compact"],
        "the clients hear that older messages made room"
    );
    assert_eq!(window, Some(SMALLER_WINDOW as u64), "and which window is left");
    assert_eq!(answer, "went on");
}

#[test]
fn an_overflow_is_told_from_a_rate_limit_and_a_too_long_answer_for_every_server() {
    use horon_agent_provider_core::failover::context_limit::is_context_limit_error;

    for overflow in [
        CONTEXT_LIMIT_ERROR,
        "This model's maximum context length is 8192 tokens. However, your messages resulted in 9000 tokens.",
        "Input tokens exceed the configured limit of 272000 tokens.",
        "the request exceeds the available context size, try increasing it (exceed_context_size_error)",
        "The input token count (1200000) exceeds the maximum number of tokens allowed (1048576).",
        "The decoder prompt (length 5000) is longer than the maximum model length of 4096.",
        "Please reduce the length of the messages or completion. (invalid_request_error, context_length_exceeded)",
        "Current length is 9000 while limit is 8192 (context_length_exceeded)",
        "This model's maximum prompt length is 131072 but the request contains 537812 tokens.",
        "input length and `max_tokens` exceed context limit: 188240 + 21333 > 200000",
        "Range of input length should be [1, 129024]",
        "Request too large for gpt-x on tokens per min (TPM): Limit 30000, Requested 40000.",
    ] {
        assert!(is_context_limit_error(overflow), "{overflow}");
    }
    for other in [
        "Rate limit exceeded: too many tokens per minute.",
        "You exceeded your current quota. Quota exceeded for metric: free_tier_input_tokens, limit: 250000",
        "`max_tokens` (100000) exceeds the maximum of 8192 output tokens",
        "Overloaded",
    ] {
        assert!(!is_context_limit_error(other), "{other}");
    }
}
