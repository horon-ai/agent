//! `/autoreview`: a reviewer for what a turn changed.
//!
//! Only a turn the user started is followed by a review. The report wakes
//! nobody, so a review never leads to another one by itself.

use crate::agent::Agent;
use crate::bus::{Bus, BusEvent, SwarmAwaitCompleted};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{RwLock, broadcast};

/// Files named to the reviewer. It reads the whole change itself.
const NAMED_FILES: usize = 40;

/// How often a waiting review checks member liveness in case a bus event was
/// dropped or missed.
const LIVENESS_POLL_INTERVAL: Duration = Duration::from_secs(30);

/// The sessions whose automatic review is still at work.
static UNDER_REVIEW: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

fn under_review() -> MutexGuard<'static, HashSet<String>> {
    UNDER_REVIEW.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Releases the session's `UNDER_REVIEW` reservation on every exit path,
/// including spawn failure, task cancellation, or panic.
struct ReviewSlot {
    session_id: String,
}

impl ReviewSlot {
    fn acquire(session_id: &str) -> Option<Self> {
        let mut set = under_review();
        if set.contains(session_id) {
            return None;
        }
        set.insert(session_id.to_string());
        Some(Self {
            session_id: session_id.to_string(),
        })
    }
}

impl Drop for ReviewSlot {
    fn drop(&mut self) {
        under_review().remove(&self.session_id);
    }
}

/// Snapshot of everything needed to start an automatic review after the turn's
/// `Agent` lock and foreground guard have already been released.
pub(super) struct PendingReview {
    slot: ReviewSlot,
    working_dir: Option<PathBuf>,
    model: Option<String>,
    prompt: String,
    registry: crate::tool::Registry,
    events: broadcast::Receiver<BusEvent>,
    swarm_members: Arc<RwLock<HashMap<String, super::SwarmMember>>>,
}

/// What the reviewer is asked to look at.
fn request(changed: &[PathBuf], working_dir: Option<&Path>) -> String {
    let mut names: Vec<String> = changed
        .iter()
        .take(NAMED_FILES)
        .map(|path| match working_dir.map(|dir| path.strip_prefix(dir)) {
            Some(Ok(inside)) => inside.display().to_string(),
            _ => path.display().to_string(),
        })
        .collect();
    if changed.len() > NAMED_FILES {
        names.push(format!("and {} more", changed.len() - NAMED_FILES));
    }
    format!("only the files that the last turn changed: {}", names.join(", "))
}

/// Synchronously capture the changed files and reviewer context while the turn
/// still holds `agent`, reserving the session's review slot without performing
/// any I/O or holding the lock across spawn.
///
/// While a review is already running, this turn's changes stay queued in `undo`
/// so the following review sees them too.
pub(super) fn prepare(
    agent: &Agent,
    swarm_members: Arc<RwLock<HashMap<String, super::SwarmMember>>>,
) -> Option<PendingReview> {
    let session_id = agent.session_id().to_string();
    let config = crate::config::config();
    if !agent.autoreview_enabled().unwrap_or(config.autoreview.enabled) {
        crate::tool::undo::take_changed(&session_id);
        return None;
    }
    let slot = ReviewSlot::acquire(&session_id)?;
    let changed = crate::tool::undo::take_changed(&session_id);
    if changed.is_empty() {
        return None;
    }
    let working_dir = agent.working_dir().map(PathBuf::from);
    let request = request(&changed, working_dir.as_deref());
    let prompt = super::runtime_commands::review_prompt(&request);
    let model = agent
        .session_for_split()
        .effective_agent_model("review", config.autoreview.model.clone());
    // Subscribe before spawn so a short-lived reviewer cannot finish unseen.
    let events = Bus::global().subscribe();
    let registry = agent.registry_sharing_compaction();
    Some(PendingReview {
        slot,
        working_dir,
        model,
        prompt,
        registry,
        events,
        swarm_members,
    })
}

fn publish_start_failure(session_id: String, error: anyhow::Error) {
    Bus::global().publish(BusEvent::SwarmAwaitCompleted(SwarmAwaitCompleted {
        session_id,
        completed: false,
        notification: format!("The automatic review did not start: {error:#}\n\n/autoreview off ends these reviews."),
        summary: "The automatic review did not start".to_string(),
        notify: true,
        wake: false,
    }));
}

fn publish_report(session_id: String, child: &str, name: &str, status: &str, report: Option<String>) {
    let outcome = if status == "ready" { "finished" } else { status };
    let summary = format!("Review by {name} ({child}) {outcome}");
    let body = report.unwrap_or_else(|| "It gave no report.".to_string());
    Bus::global().publish(BusEvent::SwarmAwaitCompleted(SwarmAwaitCompleted {
        session_id,
        completed: status == "ready",
        notification: format!("{summary}\n\n{body}"),
        summary,
        notify: true,
        wake: false,
    }));
}

async fn member_finished(
    swarm_members: &RwLock<HashMap<String, super::SwarmMember>>,
    child: &str,
) -> Option<(String, String)> {
    let members = swarm_members.read().await;
    match members.get(child) {
        None => Some((child.to_string(), "stopped".to_string())),
        Some(member)
            if matches!(
                member.status.as_str(),
                "ready" | "failed" | "stopped" | "completed" | "error"
            ) =>
        {
            let name = member.friendly_name.clone().unwrap_or_else(|| child.to_string());
            Some((name, member.status.clone()))
        }
        Some(_) => None,
    }
}

async fn wait_for_child_end(
    mut events: broadcast::Receiver<BusEvent>,
    child: &str,
    swarm_members: &RwLock<HashMap<String, super::SwarmMember>>,
    poll_interval: Duration,
) -> Option<(String, String, Option<String>)> {
    loop {
        match tokio::time::timeout(poll_interval, events.recv()).await {
            Ok(Ok(BusEvent::SwarmChildEnded {
                session_id,
                name,
                status,
                report,
            })) if session_id == child => return Some((name, status, report)),
            Ok(Ok(_)) => {}
            Ok(Err(broadcast::error::RecvError::Lagged(_))) | Err(_) => {
                if let Some((name, status)) = member_finished(swarm_members, child).await {
                    return Some((name, status, None));
                }
            }
            Ok(Err(broadcast::error::RecvError::Closed)) => return None,
        }
    }
}

impl PendingReview {
    /// Spawn the reviewer without holding the parent `Agent` lock, publish its
    /// report on completion, and always release the session's `UNDER_REVIEW`
    /// slot when done.
    pub(super) async fn start(self) {
        let PendingReview {
            slot,
            working_dir,
            model,
            prompt,
            registry,
            events,
            swarm_members,
        } = self;
        let session_id = slot.session_id.clone();
        let started = registry
            .execute(
                "swarm",
                json!({"action": "spawn", "label": "review", "prompt": prompt, "model": model}),
                crate::tool::ToolContext {
                    session_id: session_id.clone(),
                    message_id: crate::id::new_id("msg"),
                    tool_call_id: crate::id::new_id("call"),
                    working_dir,
                    stdin_request_tx: None,
                    graceful_shutdown_signal: None,
                    execution_mode: crate::tool::ToolExecutionMode::Direct,
                },
            )
            .await
            .map_err(super::runtime_commands::ask_then_repeat);

        let child = match started {
            Ok(output) => match output
                .metadata
                .as_ref()
                .and_then(|meta| meta["session_id"].as_str())
                .map(str::to_string)
            {
                Some(child) => child,
                None => {
                    publish_start_failure(
                        session_id,
                        anyhow::anyhow!("Spawn returned no structured session metadata"),
                    );
                    return;
                }
            },
            Err(error) => {
                publish_start_failure(session_id, error);
                return;
            }
        };

        if let Some((name, status, report)) =
            wait_for_child_end(events, &child, &swarm_members, LIVENESS_POLL_INTERVAL).await
        {
            publish_report(session_id, &child, &name, &status, report);
        }
        drop(slot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{Message, ToolDefinition};
    use crate::provider::{EventStream, Provider};
    use crate::tool::{Tool, ToolContext, ToolOutput};
    use async_trait::async_trait;

    struct StubProvider;

    #[async_trait]
    impl Provider for StubProvider {
        async fn complete(
            &self,
            _messages: &[Message],
            _tools: &[ToolDefinition],
            _system: &str,
            _resume_session_id: Option<&str>,
        ) -> anyhow::Result<EventStream> {
            anyhow::bail!("unused")
        }

        fn name(&self) -> &str {
            "stub"
        }

        fn fork(&self) -> Arc<dyn Provider> {
            Arc::new(Self)
        }
    }

    struct FakeSwarmSpawn {
        child_id: String,
        seen_prompts: Arc<Mutex<Vec<String>>>,
    }

    #[async_trait]
    impl Tool for FakeSwarmSpawn {
        fn name(&self) -> &str {
            "swarm"
        }

        fn description(&self) -> &str {
            "fake swarm tool"
        }

        fn parameters_schema(&self) -> serde_json::Value {
            json!({"type": "object"})
        }

        async fn execute(&self, input: serde_json::Value, _ctx: ToolContext) -> anyhow::Result<ToolOutput> {
            if let Some(prompt) = input["prompt"].as_str() {
                self.seen_prompts.lock().unwrap().push(prompt.to_string());
            }
            Ok(ToolOutput::new("spawned").with_metadata(json!({"session_id": self.child_id})))
        }
    }

    fn record_change(session_id: &str, path: &str) {
        let ctx = ToolContext {
            session_id: session_id.to_string(),
            message_id: "m1".to_string(),
            tool_call_id: crate::id::new_id("call"),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: crate::tool::ToolExecutionMode::Direct,
        };
        crate::tool::undo::record(
            &ctx,
            vec![crate::tool::undo::PendingFile {
                path: PathBuf::from(path),
                before: horon_agent_edit_safety::FileContent::Absent,
                after: horon_agent_edit_safety::FileContent::Bytes(b"updated".to_vec()),
            }],
        );
    }

    #[test]
    fn the_reviewer_is_told_which_files_changed() {
        let files: Vec<PathBuf> = (0..42)
            .map(|index| PathBuf::from(format!("/work/src/{index}.rs")))
            .collect();
        assert_eq!(
            request(&[files[0].clone(), "/etc/hosts".into()], Some(Path::new("/work"))),
            "only the files that the last turn changed: src/0.rs, /etc/hosts"
        );
        assert!(request(&files, None).ends_with("/work/src/39.rs, and 2 more"));
    }

    #[tokio::test]
    async fn prepare_and_start_cover_skip_concurrency_and_lockout_release() {
        let _sandbox = crate::auth::test_sandbox::AuthTestSandbox::new().expect("isolated home");
        let provider: Arc<dyn Provider> = Arc::new(StubProvider);
        let registry = crate::tool::Registry::empty();
        let seen_prompts = Arc::new(Mutex::new(Vec::new()));
        let child_id = format!("review_child_{}", crate::id::new_id("t"));
        registry
            .register(
                "swarm".to_string(),
                Arc::new(FakeSwarmSpawn {
                    child_id: child_id.clone(),
                    seen_prompts: Arc::clone(&seen_prompts),
                }),
            )
            .await;

        let mut agent = Agent::new(provider, registry);
        let session_id = agent.session_id().to_string();
        let members: Arc<RwLock<HashMap<String, super::super::SwarmMember>>> = Arc::new(RwLock::new(HashMap::new()));

        // Disabled session drains pending changes and starts nothing.
        agent.set_autoreview_enabled(false).expect("disable autoreview");
        record_change(&session_id, "/work/src/disabled.rs");
        assert!(prepare(&agent, Arc::clone(&members)).is_none());
        assert!(crate::tool::undo::take_changed(&session_id).is_empty());

        // Enabled read-only turn starts nothing.
        agent.set_autoreview_enabled(true).expect("enable autoreview");
        assert!(prepare(&agent, Arc::clone(&members)).is_none());

        // File-editing turn prepares a review and locks the session slot.
        record_change(&session_id, "/work/src/edited.rs");
        let pending = prepare(&agent, Arc::clone(&members)).expect("file edit prepares a review");
        assert!(under_review().contains(&session_id));

        // A second turn while the first review is active skips spawning and keeps its file for later.
        record_change(&session_id, "/work/src/later.rs");
        assert!(prepare(&agent, Arc::clone(&members)).is_none());

        // Start runs without borrowing `agent`; child end publishes a non-waking report and releases the slot.
        let mut bus_rx = Bus::global().subscribe();
        let handle = tokio::spawn(pending.start());
        tokio::task::yield_now().await;
        Bus::global().publish(BusEvent::SwarmChildEnded {
            session_id: child_id.clone(),
            name: "fox".to_string(),
            status: "ready".to_string(),
            report: Some("All clear.".to_string()),
        });
        handle.await.expect("review task completes");

        assert!(
            !under_review().contains(&session_id),
            "UNDER_REVIEW must clear when the reviewer finishes"
        );
        let prompts = seen_prompts.lock().unwrap();
        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].contains("/work/src/edited.rs"), "{}", prompts[0]);
        drop(prompts);

        let mut saw_report = false;
        while let Ok(event) = bus_rx.try_recv() {
            if let BusEvent::SwarmAwaitCompleted(done) = event
                && done.session_id == session_id
            {
                assert!(done.completed);
                assert!(!done.wake, "automatic review report must never wake a new turn");
                assert!(done.notification.contains("All clear."), "{}", done.notification);
                saw_report = true;
            }
        }
        assert!(saw_report, "review completion must publish SwarmAwaitCompleted");

        // Retained changes from the concurrent turn are now picked up by the next review.
        let second = prepare(&agent, Arc::clone(&members)).expect("retained changes start next review");
        assert!(second.prompt.contains("/work/src/later.rs"), "{}", second.prompt);
        // Dropping without completing must also release UNDER_REVIEW (RAII guard).
        drop(second);
        assert!(!under_review().contains(&session_id));
    }

    #[tokio::test]
    async fn wait_for_child_end_recovers_when_bus_lags_and_member_is_stopped() {
        let (tx, rx) = broadcast::channel::<BusEvent>(2);
        let members: Arc<RwLock<HashMap<String, super::super::SwarmMember>>> = Arc::new(RwLock::new(HashMap::new()));
        // Overflow the 2-slot channel so `rx` sees RecvError::Lagged instead of SwarmChildEnded.
        for index in 0..4 {
            let _ = tx.send(BusEvent::SwarmChildEnded {
                session_id: format!("other-{index}"),
                name: "other".to_string(),
                status: "ready".to_string(),
                report: None,
            });
        }
        let outcome = wait_for_child_end(rx, "missing-child", &members, Duration::from_millis(50)).await;
        assert_eq!(
            outcome,
            Some(("missing-child".to_string(), "stopped".to_string(), None))
        );
    }
}
