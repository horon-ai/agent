//! Resume commits once: the environment event and restored state land together,
//! and `session_start` is the success signal that follows that commit.

use super::*;
use crate::message::{Message, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::tool::Registry;
use anyhow::Result;
use async_trait::async_trait;

struct ResumeTestProvider;

#[async_trait]
impl Provider for ResumeTestProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        Err(anyhow::anyhow!("the resume tests never complete a model call"))
    }

    fn name(&self) -> &str {
        "openai"
    }

    fn model(&self) -> String {
        "resume-test-model".to_string()
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self)
    }
}

/// Isolates the process-global session store for one test.
struct ResumeTestEnv {
    _home: tempfile::TempDir,
    _runtime: tempfile::TempDir,
    previous_home: Option<std::ffi::OsString>,
    previous_runtime: Option<std::ffi::OsString>,
}

impl ResumeTestEnv {
    fn new() -> Self {
        let home = tempfile::tempdir().expect("create temp home");
        let runtime = tempfile::tempdir().expect("create temp runtime dir");
        let previous_home = std::env::var_os("HORON_HOME");
        let previous_runtime = std::env::var_os("HORON_AGENT_RUNTIME_DIR");
        crate::env::set_var("HORON_HOME", home.path());
        crate::env::set_var("HORON_AGENT_RUNTIME_DIR", runtime.path());
        crate::storage::create_store_dir(&home.path().join("sessions"), false).expect("create sessions dir");
        Self {
            _home: home,
            _runtime: runtime,
            previous_home,
            previous_runtime,
        }
    }
}

impl Drop for ResumeTestEnv {
    fn drop(&mut self) {
        for (key, value) in [
            ("HORON_HOME", self.previous_home.take()),
            ("HORON_AGENT_RUNTIME_DIR", self.previous_runtime.take()),
        ] {
            if let Some(value) = value {
                crate::env::set_var(key, value);
            } else {
                crate::env::remove_var(key);
            }
        }
    }
}

fn write_resume_fixture(session_id: &str) {
    let mut session = Session::create_with_id(session_id.to_string(), None, Some("resume fixture".to_string()));
    session.add_message(
        Role::User,
        vec![crate::message::ContentBlock::Text {
            text: "resume this session".to_string(),
            cache_control: None,
        }],
    );
    session.save().expect("save resume fixture");
}

fn resume_test_agent() -> Agent {
    let provider: Arc<dyn Provider> = Arc::new(ResumeTestProvider);
    let owner_session = Session::create_with_id("agent_owner_loading_live_resume".to_string(), None, None);
    Agent::new_with_session(provider, Registry::empty(), owner_session, None)
}

fn event_log_path(session_id: &str) -> std::path::PathBuf {
    Session::load(session_id)
        .expect("load session for its event log")
        .event_log_path()
        .expect("event log path")
}

/// Metadata commits currently durable in the session's event log.
///
/// `Session::save` is outside this scope to instrument, so a durable commit is
/// counted where it is observable: one `metadata_changed` record per save.
fn durable_metadata_commits(session_id: &str) -> usize {
    let log = event_log_path(session_id);
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .ok()
                .and_then(|record| record.get("kind").and_then(|kind| kind.as_str()).map(str::to_owned))
                .is_some_and(|kind| kind == "metadata_changed")
        })
        .count()
}

#[tokio::test]
async fn loading_live_resume_persists_env_event_in_one_save_then_fires_session_start() {
    let _lock = crate::storage::lock_test_env();
    let _env = ResumeTestEnv::new();
    let session_id = "session_loading_live_resume_happy";
    write_resume_fixture(session_id);
    let mut agent = resume_test_agent();

    let commits_before = durable_metadata_commits(session_id);
    let status = agent.restore_session(session_id).expect("resume session");
    let commits_after = durable_metadata_commits(session_id);
    assert_eq!(
        commits_after - commits_before,
        1,
        "resume must fold the environment event and restored state into one durable commit"
    );

    let attempts = resume_probe::attempts_for(session_id);
    assert_eq!(attempts.len(), 1, "one resume attempt is recorded");
    let attempt = &attempts[0];
    assert_eq!(attempt.save_succeeded, Some(true), "the coalesced save must succeed");
    assert!(
        attempt.session_start_fired,
        "session_start fires once the coalesced save has landed"
    );

    let reloaded = Session::load(session_id).expect("reload resumed session");
    let resume_snapshots = reloaded
        .env_snapshots
        .iter()
        .filter(|snapshot| snapshot.reason == "resume")
        .count();
    assert_eq!(resume_snapshots, 1, "the resume environment event survives a restart");
    assert_eq!(
        reloaded.status,
        crate::session::SessionStatus::Active,
        "the resumed state landed in the same commit as the environment event"
    );
    assert_eq!(status, crate::session::SessionStatus::Active);
    assert_eq!(reloaded.active_context().len(), 1);
}

#[tokio::test]
async fn a_one_shot_resume_is_saved_with_the_message_that_starts_its_turn() {
    let _lock = crate::storage::lock_test_env();
    let _env = ResumeTestEnv::new();
    let session_id = "session_one_shot_resume";
    write_resume_fixture(session_id);
    let mut agent = resume_test_agent().closing_after_run();

    let commits_before = durable_metadata_commits(session_id);
    agent
        .restore_session_for_one_shot_run(session_id)
        .expect("resume session");
    assert_eq!(
        durable_metadata_commits(session_id),
        commits_before,
        "the message follows at once, so nothing is saved for the restore alone"
    );
    assert!(crate::agent::resume_commit_owed(session_id));

    agent.add_turn_start_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "and go on".to_string(),
            cache_control: None,
        }],
        None,
    );
    agent.save_first_commit().expect("save the turn's first commit");
    assert!(agent.confirm_conversation(), "the disk confirms it");
    assert!(!crate::agent::resume_commit_owed(session_id));
    let attempts = resume_probe::attempts_for(session_id);
    assert_eq!(attempts.len(), 1, "one save carries the restored state and the message");
    assert!(attempts[0].session_start_fired);

    let reloaded = Session::load(session_id).expect("reload resumed session");
    assert_eq!(reloaded.active_context().len(), 2);
    assert_eq!(reloaded.status, crate::session::SessionStatus::Active);
    let resumes = reloaded
        .env_snapshots
        .iter()
        .filter(|snapshot| snapshot.reason == "resume");
    assert_eq!(resumes.count(), 1);
}

#[tokio::test]
async fn failed_resume_commit_is_retried_by_the_next_entry() {
    let _lock = crate::storage::lock_test_env();
    let _env = ResumeTestEnv::new();
    let session_id = "session_deferred_resume_failure";
    write_resume_fixture(session_id);
    let mut agent = resume_test_agent();

    crate::storage::write_session_lease(&crate::storage::SessionLease {
        session_id: session_id.to_string(),
        epoch: 1,
        away_host: Some("cloud".to_string()),
        repo_root: None,
        last_sync_snapshot: None,
        last_sync_head: None,
        updated_at: "test".to_string(),
    })
    .expect("write a lease that refuses persistence on this machine");

    agent
        .prepare_restored_session(session_id, None)
        .expect("prepare the resumed session");
    let refused = agent
        .finish_resume_persistence()
        .expect_err("a deferred commit that cannot land must report the failure");
    assert!(
        refused.downcast_ref::<crate::agent::ResumeCommitFailed>().is_some(),
        "the failure is typed so clients get a retry hint: {refused:#}"
    );
    let attempts = resume_probe::attempts_for(session_id);
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].save_succeeded, Some(false));
    assert!(
        !attempts[0].session_start_fired,
        "a failed commit must not announce session_start"
    );
    assert!(crate::agent::resume_commit_owed(session_id), "the barrier stays closed");

    crate::storage::remove_session_lease(session_id);
    agent
        .append_user_context_message("hello", Vec::new())
        .expect("the next entry retries the commit and then runs");
    let attempts = resume_probe::attempts_for(session_id);
    assert_eq!(attempts.len(), 2, "the retry is a second commit attempt");
    assert_eq!(attempts[1].save_succeeded, Some(true));
    assert_eq!(
        attempts.iter().filter(|attempt| attempt.session_start_fired).count(),
        1,
        "session_start fires once, for the commit that landed"
    );
    assert!(!crate::agent::resume_commit_owed(session_id));
}

/// Sessions imported by an earlier build store the other agent's session id and
/// model. Neither exists here, and a request that names them is refused.
#[tokio::test]
async fn an_imported_transcript_resumes_on_this_provider() {
    let _lock = crate::storage::lock_test_env();
    let _env = ResumeTestEnv::new();
    let session_id = "imported_cc_resume_fixture";
    write_resume_fixture(session_id);
    let mut stored = Session::load(session_id).expect("load the fixture");
    stored.provider_session_id = Some("resume_fixture".to_string());
    stored.provider_key = Some("claude-code".to_string());
    stored.model = Some("other-agent-model".to_string());
    stored.save().expect("store the foreign ids");
    drop(stored);

    let mut agent = resume_test_agent();
    agent.restore_session(session_id).expect("resume the import");
    assert_eq!(agent.provider_session_id, None);
    assert_eq!(agent.session.model.as_deref(), Some("resume-test-model"));
}
