use super::*;
use crate::message::{Message, StreamEvent, ToolDefinition};
use crate::provider::{EventStream, Provider};
use crate::tool::Registry;
use async_trait::async_trait;
use std::sync::Arc;
use tokio::sync::mpsc as tokio_mpsc;
use tokio_stream::wrappers::ReceiverStream;

#[tokio::test]
async fn memory_cli_project_import_uses_explicit_directory_and_persists() {
    let _guard = crate::storage::lock_test_env();
    let _saved = SavedEnv::capture(&["HORON_HOME"]);
    let temp = tempfile::tempdir().expect("temp dir");
    crate::env::set_var("HORON_HOME", temp.path().join("home"));
    let project = temp.path().join("project");
    std::fs::create_dir_all(&project).expect("create project");

    let entry = crate::memory::MemoryEntry::new(
        crate::memory::MemoryCategory::Fact,
        "persisted project memory".to_string(),
    );
    let input = temp.path().join("memories.json");
    std::fs::write(
        &input,
        serde_json::to_vec(&vec![entry.clone()]).expect("serialize memory"),
    )
    .expect("write import");

    run_memory_command_for_dir(
        MemorySubcommand::Import {
            input: input.display().to_string(),
            scope: "project".to_string(),
            overwrite: false,
        },
        Some(project.clone()),
    )
    .await
    .expect("import project memory");

    let reloaded = crate::memory::MemoryManager::new()
        .with_project_dir(project)
        .load_project_graph()
        .expect("reload project graph");
    assert_eq!(
        reloaded.get_memory(&entry.id).map(|memory| memory.content.as_str()),
        Some("persisted project memory")
    );

    let fifo = temp.path().join("hang.fifo");
    if std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|status| status.success() && fifo.exists())
    {
        let err = run_memory_command_for_dir(
            MemorySubcommand::Import {
                input: fifo.display().to_string(),
                scope: "global".to_string(),
                overwrite: false,
            },
            None,
        )
        .await
        .expect_err("FIFO memory import must be refused");
        assert!(format!("{err:#}").contains("not a regular file"), "{err}");
    }
}

pub(super) struct SavedEnv {
    vars: Vec<(String, Option<String>)>,
}

impl SavedEnv {
    pub(super) fn capture(keys: &[&str]) -> Self {
        Self {
            vars: keys
                .iter()
                .map(|key| (key.to_string(), std::env::var(key).ok()))
                .collect(),
        }
    }
}

impl Drop for SavedEnv {
    fn drop(&mut self) {
        for (key, value) in &self.vars {
            if let Some(value) = value {
                crate::env::set_var(key, value);
            } else {
                crate::env::remove_var(key);
            }
        }
    }
}

struct TestProvider;

#[async_trait]
impl Provider for TestProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<EventStream> {
        let (tx, rx) = tokio_mpsc::channel::<Result<StreamEvent>>(4);
        tokio::spawn(async move {
            let _ = tx.send(Ok(StreamEvent::TextDelta("ok".to_string()))).await;
            let _ = tx
                .send(Ok(StreamEvent::MessageEnd {
                    stop_reason: Some("end_turn".to_string()),
                }))
                .await;
        });
        Ok(Box::pin(ReceiverStream::new(rx)))
    }

    fn name(&self) -> &str {
        "test"
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self)
    }
}

#[tokio::test]
async fn one_shot_output_modes_close_sessions_and_clear_active_pid_markers() {
    let _guard = crate::storage::lock_test_env();
    let _saved = SavedEnv::capture(&["HORON_HOME", "HORON_AGENT_RUN_AUTO_POKE"]);
    let temp = tempfile::tempdir().expect("tempdir");
    crate::env::set_var("HORON_HOME", temp.path());
    crate::env::set_var("HORON_AGENT_RUN_AUTO_POKE", "0");

    for (mode, emit_json, emit_ndjson) in [("plain", false, false), ("json", true, false), ("ndjson", false, true)] {
        let provider: Arc<dyn Provider> = Arc::new(TestProvider);
        let registry = Registry::new(provider.clone()).await;
        let mut agent = crate::agent::Agent::new(provider.clone(), registry);
        let session_id = agent.session_id().to_string();
        let marker = crate::storage::active_pids_dir()
            .expect("active PID directory")
            .join(&session_id);
        assert!(marker.exists(), "{mode} session should start active");

        run_single_message_with_agent(
            &mut agent,
            provider,
            "Return the test response.",
            emit_json,
            emit_ndjson,
            RunLimits::default(),
        )
        .await
        .unwrap_or_else(|error| panic!("{mode} run failed: {error:#}"));

        assert!(!marker.exists(), "{mode} run left an active PID marker behind");
        let persisted =
            crate::session::Session::load(&session_id).unwrap_or_else(|error| panic!("load {mode} session: {error:#}"));
        assert!(
            matches!(persisted.status, crate::session::SessionStatus::Closed),
            "{mode} run persisted status {:?}",
            persisted.status
        );
        assert!(
            !crate::session::find_recent_crashed_sessions()
                .iter()
                .any(|(id, _)| id == &session_id),
            "{mode} run was rediscovered as a stale-PID crash"
        );
    }
}

#[tokio::test]
async fn resumed_one_shot_closes_the_restored_session() {
    let _guard = crate::storage::lock_test_env();
    let _saved = SavedEnv::capture(&["HORON_HOME", "HORON_AGENT_RUN_AUTO_POKE"]);
    let temp = tempfile::tempdir().expect("tempdir");
    crate::env::set_var("HORON_HOME", temp.path());
    crate::env::set_var("HORON_AGENT_RUN_AUTO_POKE", "0");

    let provider: Arc<dyn Provider> = Arc::new(TestProvider);
    let registry = Registry::new(provider.clone()).await;
    let mut original = crate::agent::Agent::new(provider.clone(), registry);
    original
        .run_once_capture("Seed the resumed one-shot session.")
        .await
        .expect("seed resumed session");
    let session_id = original.session_id().to_string();
    original.mark_closed();

    let registry = Registry::new(provider.clone()).await;
    let mut resumed = crate::agent::Agent::new(provider.clone(), registry);
    restore_agent_session_if_requested(&mut resumed, Some(&session_id)).expect("restore one-shot session");
    let marker = crate::storage::active_pids_dir()
        .expect("active PID directory")
        .join(&session_id);
    assert!(marker.exists(), "restored session should be active while running");

    run_single_message_with_agent(
        &mut resumed,
        provider,
        "Finish the resumed one-shot session.",
        true,
        false,
        RunLimits::default(),
    )
    .await
    .expect("run resumed one-shot session");

    assert!(!marker.exists(), "resumed run left its active PID marker");
    let persisted = crate::session::Session::load(&session_id).expect("load resumed session");
    assert!(matches!(persisted.status, crate::session::SessionStatus::Closed));
    assert!(
        !crate::session::find_recent_crashed_sessions()
            .iter()
            .any(|(id, _)| id == &session_id),
        "resumed run was rediscovered as a stale-PID crash"
    );
}

struct OpenAISlotProvider;

#[async_trait]
impl Provider for OpenAISlotProvider {
    async fn complete(&self, _: &[Message], _: &[ToolDefinition], _: &str, _: Option<&str>) -> Result<EventStream> {
        unreachable!()
    }
    fn name(&self) -> &str {
        "OpenAI"
    }
    fn model(&self) -> String {
        "mock-model".to_string()
    }
    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(OpenAISlotProvider)
    }
}

#[test]
fn export_transcript_refuses_fifo_output_without_blocking() {
    let _lock = crate::storage::lock_test_env();
    let _saved = SavedEnv::capture(&["HORON_HOME"]);
    let home = tempfile::TempDir::new().expect("temp dir");
    crate::env::set_var("HORON_HOME", home.path());
    let mut session = crate::session::Session::create(None, Some("fifo-export".to_string()));
    session.add_message(
        crate::message::Role::User,
        vec![crate::message::ContentBlock::Text {
            text: "내보내기 FIFO 테스트".to_string(),
            cache_control: None,
        }],
    );
    session.save().expect("save session");

    let fifo = home.path().join("export.fifo");
    if !std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|status| status.success() && fifo.exists())
    {
        return;
    }

    let err = crate::cli::sessions::export_transcript(&session.id, Some(&fifo), false, false)
        .expect_err("FIFO export target must be refused without blocking");
    assert!(err.to_string().contains("not a regular file"), "{err}");
}

#[test]
fn memory_export_refuses_fifo_output_without_blocking() {
    let dir = tempfile::TempDir::new().expect("temp dir");
    let fifo = dir.path().join("memories.fifo");
    if !std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|status| status.success() && fifo.exists())
    {
        return;
    }

    let mut entries = Vec::new();
    let err = write_redacted_memory_export(&mut entries, &fifo)
        .expect_err("FIFO memory export target must be refused without blocking");
    assert!(err.to_string().contains("not a regular file"), "{err}");
}

#[path = "commands_tests/ndjson_reporting.rs"]
mod ndjson_reporting;
