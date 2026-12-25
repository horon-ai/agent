use super::*;
use crate::provider::{EventStream, Provider};
use jobs::{DiscardReason, JobOutcomeKind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Semaphore;
const WINDOW: usize = 200_000;
const MESSAGE_CHARS: usize = 4_000;

fn text_message(role: Role, text: &str) -> Message {
    Message {
        role,
        content: vec![ContentBlock::Text {
            text: text.to_string(),
            cache_control: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    }
}

fn messages(count: usize) -> Vec<Message> {
    (0..count)
        .map(|index| {
            let role = if index % 2 == 0 { Role::User } else { Role::Assistant };
            text_message(role, &"x".repeat(MESSAGE_CHARS))
        })
        .collect()
}

fn artifact_json(goal: &str) -> String {
    serde_json::json!({
        "goal": goal,
        "done": ["summarized the covered range"],
        "incomplete": [],
        "cancelled": [],
        "files": [],
        "evidence": ["compaction_jobs test fixture"],
        "decisions": [],
        "next_action": "continue"
    })
    .to_string()
}

struct GatedProvider {
    permits: Arc<Semaphore>,
    calls: Arc<AtomicUsize>,
    failures_before_success: Arc<AtomicUsize>,
    error_text: &'static str,
    window: usize,
}

impl GatedProvider {
    fn new(failures_before_success: usize, error_text: &'static str) -> (Self, Arc<Semaphore>) {
        let permits = Arc::new(Semaphore::new(0));
        (
            Self {
                permits: Arc::clone(&permits),
                calls: Arc::new(AtomicUsize::new(0)),
                failures_before_success: Arc::new(AtomicUsize::new(failures_before_success)),
                error_text,
                window: WINDOW,
            },
            permits,
        )
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl Provider for GatedProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        Ok(Box::pin(futures::stream::empty()))
    }

    fn name(&self) -> &str {
        "scripted"
    }

    fn model(&self) -> String {
        "scripted-model".to_string()
    }

    fn context_window(&self) -> usize {
        self.window
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self {
            permits: Arc::clone(&self.permits),
            calls: Arc::clone(&self.calls),
            failures_before_success: Arc::clone(&self.failures_before_success),
            error_text: self.error_text,
            window: self.window,
        })
    }

    async fn complete_simple(&self, prompt: &str, _system: &str) -> Result<String> {
        Ok(artifact_json(&format!("summarized {} chars", prompt.len())))
    }

    async fn complete_simple_with_usage(
        &self,
        prompt: &str,
        system: &str,
    ) -> Result<(String, horon_agent_provider_core::SimpleCompletionUsage)> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let remaining = self.failures_before_success.load(Ordering::SeqCst);
        if remaining > 0 {
            self.failures_before_success.fetch_sub(1, Ordering::SeqCst);
            return Err(anyhow::anyhow!(self.error_text));
        }
        let permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| anyhow::anyhow!("gate closed"))?;
        permit.forget();
        Ok((
            self.complete_simple(prompt, system).await?,
            horon_agent_provider_core::SimpleCompletionUsage::default(),
        ))
    }
}

fn started_manager() -> (CompactionManager, Vec<Message>, Arc<GatedProvider>, Arc<Semaphore>) {
    let mut manager = CompactionManager::new().with_budget(WINDOW);
    let messages = messages(40);
    for _ in &messages {
        manager.notify_message_added();
    }
    let (provider, permits) = GatedProvider::new(0, "");
    let provider = Arc::new(provider);
    manager
        .force_compact_with(&messages, provider.clone())
        .expect("manual compaction starts");
    (manager, messages, provider, permits)
}

async fn finish_task(manager: &mut CompactionManager) -> Result<CompactionResult, JobFailure> {
    let handle = manager.pending_task.take().expect("pending task");
    handle.await.expect("task joins")
}

async fn reinsert_finished(manager: &mut CompactionManager, joined: Result<CompactionResult, JobFailure>) {
    let handle = tokio::spawn(async move { joined });
    while !handle.is_finished() {
        tokio::task::yield_now().await;
    }
    manager.pending_task = Some(handle);
}

#[tokio::test(start_paused = true)]
async fn compaction_jobs_happy_tail_append_applies_exactly_once() {
    let _lock = crate::storage::lock_test_env();
    let (mut manager, messages, provider, permits) = started_manager();
    let job = manager.pending_job.clone().expect("job");
    let job_id = job.id;
    let cutoff = manager.pending_cutoff;
    assert!(cutoff > 0, "the job must plan a covered range");

    let mut extended = messages.clone();
    extended.push(text_message(Role::User, "appended while summarizing"));
    manager.notify_message_added();

    permits.add_permits(1);
    let result = finish_task(&mut manager).await.expect("job succeeds");
    assert_eq!(result.job_id, job_id);
    reinsert_finished(&mut manager, Ok(result)).await;

    manager.check_and_apply_compaction_with(&extended);

    let report = manager.take_job_report().expect("job report");
    assert_eq!(report.outcome, JobOutcomeKind::Applied);
    assert_eq!(report.covered, cutoff);
    assert_eq!(report.job_id, job_id);
    assert_eq!(manager.compacted_count(), cutoff);
    assert_eq!(
        manager.active_messages(&extended).len(),
        extended.len() - cutoff,
        "the message appended mid-flight must stay live"
    );
    assert!(
        matches!(
            manager.active_messages(&extended).last(),
            Some(last) if std::ptr::eq(last, extended.last().expect("appended message"))
        ),
        "the live tail ends with the mid-flight append"
    );
    assert!(
        !manager.is_compacting(),
        "the slot is released after a single application"
    );

    let before = manager.compacted_count();
    manager.check_and_apply_compaction_with(&extended);
    assert_eq!(
        manager.compacted_count(),
        before,
        "a completed job must not be charged or applied twice"
    );
    assert!(manager.take_job_report().is_none(), "no second disposition for one job");
    assert_eq!(provider.calls(), 1, "one provider call per job");

    let replay = CompactionResult {
        job_id,
        summary_text: "replayed summary".to_string(),
        openai_encrypted_content: None,
        native_window: Vec::new(),
        native_route: None,
        duration_ms: 1,
        summarized_messages: cutoff,
        covered_messages: cutoff,
        input_tokens: None,
        output_tokens: None,
        restoration: None,
        handoff: false,
    };
    manager.pending_job = Some(job);
    manager.pending_cutoff = cutoff;
    reinsert_finished(&mut manager, Ok(replay)).await;
    manager.check_and_apply_compaction_with(&extended);
    let report = manager.take_job_report().expect("replay disposition");
    assert_eq!(report.outcome, JobOutcomeKind::Discarded(DiscardReason::AlreadyApplied));
    assert_eq!(
        manager.compacted_count(),
        before,
        "a replayed result for an applied job changes nothing"
    );
    assert_ne!(
        manager.active_summary.as_ref().map(|summary| summary.text.as_str()),
        Some("replayed summary"),
        "the applied summary is not overwritten"
    );
}

#[tokio::test(start_paused = true)]
async fn a_second_compaction_of_one_history_is_applied() {
    let _lock = crate::storage::lock_test_env();
    let (mut manager, mut history, provider, permits) = started_manager();
    permits.add_permits(2);
    let first = finish_task(&mut manager).await;
    reinsert_finished(&mut manager, first).await;
    manager.check_and_apply_compaction_with(&history);
    let covered_once = manager.compacted_count();
    assert!(covered_once > 0, "the first job covers a range");
    let _ = manager.take_job_report();

    let grown = messages(30);
    for _ in &grown {
        manager.notify_message_added();
    }
    history.extend(grown);
    manager
        .force_compact_with(&history, provider)
        .expect("a second compaction starts");
    let second = finish_task(&mut manager).await;
    reinsert_finished(&mut manager, second).await;
    manager.check_and_apply_compaction_with(&history);

    let report = manager.take_job_report().expect("second job report");
    assert_eq!(report.outcome, JobOutcomeKind::Applied);
    assert!(manager.compacted_count() > covered_once, "the boundary moves on");
}
