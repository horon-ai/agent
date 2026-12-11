//! Local memory backend integration tests: sync scheduling, regeneration
//! preservation, learned.md handling, payload trimming, model selection, lease
//! heartbeat, and memory:// reads.

use async_trait::async_trait;
use futures::stream;
use horon_agent_base::config::{Config, LocalMemoriesConfig, MemoryBackendKind};
use horon_agent_base::memory_backends::{ProjectIdentity, SessionMemoryContext, handle_slash_command, local};
use horon_agent_base::message::{ContentBlock, Message, Role, StreamEvent, ToolDefinition};
use horon_agent_base::provider::{EventStream, Provider};
use horon_agent_base::session::Session;
use horon_agent_session_store::{MemoryOffRange, WorkingDirEpoch};
use serde_json::json;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};

#[path = "memory_local/storage_compat.rs"]
mod storage_compat;

static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct EnvHomeGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    prev_home: Option<std::ffi::OsString>,
}

impl EnvHomeGuard {
    fn new() -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().expect("temp HORON_HOME");
        let prev_home = std::env::var_os("HORON_HOME");
        horon_agent_base::env::set_var("HORON_HOME", dir.path());
        Config::invalidate_cache();
        Self {
            _lock: lock,
            _dir: dir,
            prev_home,
        }
    }

    fn path(&self) -> &std::path::Path {
        self._dir.path()
    }
}

impl Drop for EnvHomeGuard {
    fn drop(&mut self) {
        match self.prev_home.take() {
            Some(prev) => horon_agent_base::env::set_var("HORON_HOME", prev),
            None => horon_agent_base::env::remove_var("HORON_HOME"),
        }
        Config::invalidate_cache();
    }
}

/// Scripted provider that records each request's user prompt and honors model selection.
struct ScriptedProvider {
    responses: Arc<Mutex<VecDeque<Vec<StreamEvent>>>>,
    prompts: Arc<Mutex<Vec<String>>>,
    model: Arc<Mutex<String>>,
}

impl ScriptedProvider {
    fn shared(responses: VecDeque<Vec<StreamEvent>>) -> Arc<Self> {
        Arc::new(Self {
            responses: Arc::new(Mutex::new(responses)),
            prompts: Arc::new(Mutex::new(Vec::new())),
            model: Arc::new(Mutex::new("scripted-model".to_string())),
        })
    }

    fn with_texts(texts: Vec<String>) -> Arc<dyn Provider> {
        Self::scripted_with_texts(texts)
    }

    fn scripted_with_texts(texts: Vec<String>) -> Arc<Self> {
        let queue: VecDeque<Vec<StreamEvent>> = texts
            .into_iter()
            .map(|t| vec![StreamEvent::TextDelta(t), StreamEvent::TextDone])
            .collect();
        Self::shared(queue)
    }

    fn recorded_prompts(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }

    fn selected_model(&self) -> String {
        self.model.lock().unwrap().clone()
    }
}

#[async_trait]
impl Provider for ScriptedProvider {
    async fn complete(
        &self,
        messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        let prompt = messages
            .iter()
            .filter(|message| message.role == Role::User)
            .flat_map(|message| message.content.iter())
            .filter_map(|block| match block {
                ContentBlock::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        self.prompts.lock().unwrap().push(prompt);
        let next = self.responses.lock().unwrap().pop_front().unwrap_or_default();
        Ok(Box::pin(stream::iter(next.into_iter().map(Ok))))
    }

    fn name(&self) -> &'static str {
        "scripted"
    }

    fn model(&self) -> String {
        self.model.lock().unwrap().clone()
    }

    fn set_model(&self, model: &str) -> anyhow::Result<()> {
        *self.model.lock().unwrap() = model.to_string();
        Ok(())
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self {
            responses: Arc::clone(&self.responses),
            prompts: Arc::clone(&self.prompts),
            model: Arc::clone(&self.model),
        })
    }
}

fn write_canonical_session(project: &Path, id: &str, user: &str, assistant: &str) {
    let mut session = Session::create_with_id(id.to_string(), None, None);
    session.working_dir = Some(project.to_string_lossy().to_string());
    session.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: user.to_string(),
            cache_control: None,
        }],
    );
    session.add_message(
        Role::Assistant,
        vec![ContentBlock::Text {
            text: assistant.to_string(),
            cache_control: None,
        }],
    );
    session.save().expect("canonical session saves");
}

fn write_moved_session(first: &Path, second: &Path, id: &str) {
    let mut session = Session::create_with_id(id.to_string(), None, None);
    session.working_dir = Some(first.to_string_lossy().to_string());
    session.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: BUILD_LOCK_USER.to_string(),
            cache_control: None,
        }],
    );
    session.save().expect("first project save");
    session.working_dir = Some(second.to_string_lossy().to_string());
    session.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: BUILD_LOCK_ASSISTANT.to_string(),
            cache_control: None,
        }],
    );
    session.save().expect("moved project save");
}

fn stage1_text() -> String {
    json!({
        "rollout_slug": "build-lock-setup",
        "rollout_summary": "Established build-lock wrapper for cargo commands.",
        "raw_memory": "- Wrap cargo commands with ~/.local/bin/build-lock."
    })
    .to_string()
}

fn phase2_text() -> String {
    json!({
        "memory_md": "# Project Memory\n- Wrap cargo commands with build-lock.",
        "memory_summary": "- Always wrap cargo with build-lock.",
        "skills": [
            { "name": "cargo-build-lock", "content": "---\nname: cargo-build-lock\n---\nUse build-lock." }
        ]
    })
    .to_string()
}

const BUILD_LOCK_USER: &str = "Please configure the build lock so parallel cargo runs do not fight over target/.";
const BUILD_LOCK_ASSISTANT: &str =
    "Always wrap cargo commands with ~/.local/bin/build-lock to serialize target directory writes.";

#[tokio::test]
async fn local_pipeline_skips_the_active_session() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let project_dir = local::project_dir_for(&identity).unwrap();
    let db_path = local::storage::coordinator_db_path().unwrap();

    write_canonical_session(project.path(), "local_active_1", BUILD_LOCK_USER, BUILD_LOCK_ASSISTANT);
    write_canonical_session(
        project.path(),
        "local_finished_1",
        BUILD_LOCK_USER,
        BUILD_LOCK_ASSISTANT,
    );

    let provider = ScriptedProvider::with_texts(vec![stage1_text(), phase2_text()]);
    let cfg = LocalMemoriesConfig {
        min_rollout_idle_hours: 0,
        ..Default::default()
    };
    let outcome = local::pipeline::run_pipeline(
        &identity,
        &project_dir,
        &db_path,
        &cfg,
        local::pipeline::PipelineRunOptions {
            exclude_session_id: Some("local_active_1"),
            force_phase2: false,
            ignore_idle_filter: true,
            provider_override: Some(&provider),
        },
    )
    .await
    .expect("local pipeline runs");
    assert_eq!(outcome.stage1_processed, 1);

    let conn = local::storage::open_coordinator_db(&db_path).unwrap();
    let outputs = local::storage::list_stage1_outputs(&conn, &identity.bank_slug, 10).unwrap();
    let ids: Vec<&str> = outputs.iter().map(|output| output.thread_id.as_str()).collect();
    assert_eq!(ids, vec!["local_finished_1"]);
}

#[tokio::test]
async fn local_pipeline_skips_sessions_inside_the_idle_window() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let project_dir = local::project_dir_for(&identity).unwrap();
    let db_path = local::storage::coordinator_db_path().unwrap();

    write_canonical_session(project.path(), "local_fresh_1", BUILD_LOCK_USER, BUILD_LOCK_ASSISTANT);

    let cfg = LocalMemoriesConfig::default();
    assert_eq!(cfg.min_rollout_idle_hours, 12);
    let outcome = local::pipeline::run_pipeline(
        &identity,
        &project_dir,
        &db_path,
        &cfg,
        local::pipeline::PipelineRunOptions {
            exclude_session_id: None,
            force_phase2: false,
            ignore_idle_filter: false,
            provider_override: None,
        },
    )
    .await
    .expect("local pipeline runs");
    assert_eq!(outcome.stage1_processed, 0, "a fresh session is not summarized yet");
    assert!(!outcome.phase2_ran);
}

#[tokio::test]
async fn local_sync_schedules_a_run_at_the_next_start() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let project_dir = local::project_dir_for(&identity).unwrap();

    write_canonical_session(project.path(), "local_fresh_1", BUILD_LOCK_USER, BUILD_LOCK_ASSISTANT);

    let cfg = LocalMemoriesConfig::default();
    let reply = local::sync_now(&identity, &cfg, Some("local_current"), false)
        .await
        .expect("sync schedules");
    assert!(reply.message.contains("next session start"), "{}", reply.message);
    let marker = project_dir.join(local::SYNC_REQUEST_FILE);
    assert!(marker.is_file(), "the scheduled run is recorded for the next start");
    assert!(!project_dir.join("MEMORY.md").exists(), "sync must not run immediately");

    let provider = ScriptedProvider::with_texts(vec![stage1_text(), phase2_text()]);
    let outcome = local::run_startup_pipeline(&identity, &cfg, "local_current", Some(&provider))
        .await
        .expect("scheduled startup runs");
    assert_eq!(
        outcome.stage1_processed, 1,
        "the scheduled run bypasses the idle window"
    );
    assert!(outcome.phase2_ran);
    assert!(!marker.exists(), "the marker is consumed after a successful run");
    assert!(project_dir.join("MEMORY.md").is_file());
}

#[tokio::test]
async fn local_phase2_failure_preserves_previous_memory() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let project_dir = local::project_dir_for(&identity).unwrap();
    let db_path = local::storage::coordinator_db_path().unwrap();

    write_canonical_session(project.path(), "local_done_1", BUILD_LOCK_USER, BUILD_LOCK_ASSISTANT);

    let cfg = LocalMemoriesConfig {
        min_rollout_idle_hours: 0,
        phase2_retry_delay_seconds: 0,
        ..Default::default()
    };
    let provider = ScriptedProvider::with_texts(vec![stage1_text(), phase2_text()]);
    local::pipeline::run_pipeline(
        &identity,
        &project_dir,
        &db_path,
        &cfg,
        local::pipeline::PipelineRunOptions {
            exclude_session_id: None,
            force_phase2: false,
            ignore_idle_filter: true,
            provider_override: Some(&provider),
        },
    )
    .await
    .expect("local pipeline runs");

    let memory_before = std::fs::read_to_string(project_dir.join("MEMORY.md")).unwrap();
    let summary_before = std::fs::read_to_string(project_dir.join("memory_summary.md")).unwrap();
    let skill_before =
        std::fs::read_to_string(project_dir.join("skills").join("cargo-build-lock").join("SKILL.md")).unwrap();

    // A malformed regeneration must leave the consolidated knowledge untouched.
    let malformed = ScriptedProvider::with_texts(vec!["not a json object".to_string()]);
    local::pipeline::run_pipeline(
        &identity,
        &project_dir,
        &db_path,
        &cfg,
        local::pipeline::PipelineRunOptions {
            exclude_session_id: None,
            force_phase2: true,
            ignore_idle_filter: true,
            provider_override: Some(&malformed),
        },
    )
    .await
    .expect_err("a malformed phase 2 response fails the run");

    // A valid but empty regeneration must be refused rather than wiping memory.
    let empty = ScriptedProvider::with_texts(vec![
        json!({
            "memory_md": "",
            "memory_summary": "",
            "skills": []
        })
        .to_string(),
    ]);
    local::pipeline::run_pipeline(
        &identity,
        &project_dir,
        &db_path,
        &cfg,
        local::pipeline::PipelineRunOptions {
            exclude_session_id: None,
            force_phase2: true,
            ignore_idle_filter: true,
            provider_override: Some(&empty),
        },
    )
    .await
    .expect_err("an empty phase 2 response is refused");

    assert_eq!(
        std::fs::read_to_string(project_dir.join("MEMORY.md")).unwrap(),
        memory_before
    );
    assert_eq!(
        std::fs::read_to_string(project_dir.join("memory_summary.md")).unwrap(),
        summary_before
    );
    assert_eq!(
        std::fs::read_to_string(project_dir.join("skills").join("cargo-build-lock").join("SKILL.md")).unwrap(),
        skill_before
    );
}

#[tokio::test]
async fn local_learned_file_is_preserved_until_clear() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let project_dir = local::project_dir_for(&identity).unwrap();
    let db_path = local::storage::coordinator_db_path().unwrap();

    write_canonical_session(project.path(), "local_done_1", BUILD_LOCK_USER, BUILD_LOCK_ASSISTANT);

    // `learned.md` is a preserved user file, never a tool-written store.
    std::fs::create_dir_all(&project_dir).unwrap();
    let learned_path = project_dir.join("learned.md");
    let learned = "# Learned Lessons\n\n- [2026-01-01] Wrap cargo calls in build-lock.\n";
    std::fs::write(&learned_path, learned).unwrap();

    let provider = ScriptedProvider::with_texts(vec![stage1_text(), phase2_text()]);
    let cfg = LocalMemoriesConfig {
        min_rollout_idle_hours: 0,
        ..Default::default()
    };
    local::pipeline::run_pipeline(
        &identity,
        &project_dir,
        &db_path,
        &cfg,
        local::pipeline::PipelineRunOptions {
            exclude_session_id: None,
            force_phase2: false,
            ignore_idle_filter: true,
            provider_override: Some(&provider),
        },
    )
    .await
    .expect("local pipeline runs");

    assert_eq!(std::fs::read_to_string(&learned_path).unwrap(), learned);
    let guidance = local::build_developer_instructions(&identity, &cfg).expect("guidance rendered");
    assert!(guidance.contains("Wrap cargo calls in build-lock."));
    assert!(
        guidance.contains("current user instruction"),
        "the prompt says current user and code take precedence: {guidance}"
    );

    local::clear(&identity).unwrap();
    assert!(!learned_path.exists(), "clear removes the local memory directory");
}

#[tokio::test]
async fn local_memory_root_url_guard_refuses_escapes() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let project_dir = local::project_dir_for(&identity).unwrap();
    std::fs::create_dir_all(project_dir.join("skills").join("cargo-build-lock")).unwrap();
    std::fs::write(project_dir.join("MEMORY.md"), "# Project Memory\n").unwrap();
    std::fs::write(
        project_dir.join("skills").join("cargo-build-lock").join("SKILL.md"),
        "Use build-lock.",
    )
    .unwrap();

    let listing = local::read_memory_url(&identity, "root").unwrap();
    assert!(listing.contains("memory://root/MEMORY.md"));
    assert!(listing.contains("memory://root/skills/cargo-build-lock/SKILL.md"));
    let skill_doc = local::read_memory_url(&identity, "root/skills/cargo-build-lock/SKILL.md").unwrap();
    assert!(skill_doc.contains("Use build-lock."));
    let traversal =
        local::read_memory_url(&identity, "root/../../etc/passwd").expect_err("path traversal must be refused");
    assert!(traversal.to_string().contains("Refused path traversal"), "{traversal}");
}

#[tokio::test]
async fn local_rollout_payload_percent_limits_the_stage1_prompt() {
    let _home = EnvHomeGuard::new();
    let short_project = tempfile::tempdir().unwrap();
    let full_project = tempfile::tempdir().unwrap();
    let short_identity = ProjectIdentity::from_working_dir(Some(short_project.path().to_str().unwrap()));
    let full_identity = ProjectIdentity::from_working_dir(Some(full_project.path().to_str().unwrap()));
    let db_path = local::storage::coordinator_db_path().unwrap();
    let long_user = "Decision: keep the release checklist in the repository. ".repeat(700);

    write_canonical_session(
        short_project.path(),
        "local_payload_short",
        &long_user,
        BUILD_LOCK_ASSISTANT,
    );
    write_canonical_session(
        full_project.path(),
        "local_payload_full",
        &long_user,
        BUILD_LOCK_ASSISTANT,
    );

    let provider =
        ScriptedProvider::scripted_with_texts(vec![stage1_text(), phase2_text(), stage1_text(), phase2_text()]);
    let dyn_provider: Arc<dyn Provider> = provider.clone();

    for (identity, percent) in [(&short_identity, 0.1_f64), (&full_identity, 1.0_f64)] {
        let project_dir = local::project_dir_for(identity).unwrap();
        let cfg = LocalMemoriesConfig {
            min_rollout_idle_hours: 0,
            rollout_payload_percent: percent,
            ..Default::default()
        };
        local::pipeline::run_pipeline(
            identity,
            &project_dir,
            &db_path,
            &cfg,
            local::pipeline::PipelineRunOptions {
                exclude_session_id: None,
                force_phase2: false,
                ignore_idle_filter: true,
                provider_override: Some(&dyn_provider),
            },
        )
        .await
        .expect("local pipeline runs");
    }

    let prompts = provider.recorded_prompts();
    let short_prompt = prompts
        .iter()
        .find(|prompt| prompt.contains("local_payload_short"))
        .expect("short-percent stage1 prompt recorded");
    let full_prompt = prompts
        .iter()
        .find(|prompt| prompt.contains("local_payload_full"))
        .expect("full-percent stage1 prompt recorded");
    assert!(
        full_prompt.len() > short_prompt.len() * 2,
        "10% payload ({}) must be much smaller than 100% ({})",
        short_prompt.len(),
        full_prompt.len()
    );
}

#[tokio::test]
async fn local_selected_model_is_used_by_both_phases() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let project_dir = local::project_dir_for(&identity).unwrap();
    let db_path = local::storage::coordinator_db_path().unwrap();
    write_canonical_session(project.path(), "local_model_1", BUILD_LOCK_USER, BUILD_LOCK_ASSISTANT);

    let provider = ScriptedProvider::scripted_with_texts(vec![stage1_text(), phase2_text()]);
    horon_agent_base::provider::set_active_provider(provider.clone() as Arc<dyn Provider>);

    let cfg = LocalMemoriesConfig {
        min_rollout_idle_hours: 0,
        model: Some("selected-memory-model".to_string()),
        ..Default::default()
    };
    let outcome = local::pipeline::run_pipeline(
        &identity,
        &project_dir,
        &db_path,
        &cfg,
        local::pipeline::PipelineRunOptions {
            exclude_session_id: None,
            force_phase2: false,
            ignore_idle_filter: true,
            provider_override: None,
        },
    )
    .await
    .expect("local pipeline runs");
    assert_eq!(outcome.stage1_processed, 1);
    assert!(outcome.phase2_ran);
    assert_eq!(provider.selected_model(), "selected-memory-model");
}

#[tokio::test]
async fn local_excludes_sessions_that_moved_projects() {
    let _home = EnvHomeGuard::new();
    let first_project = tempfile::tempdir().unwrap();
    let second_project = tempfile::tempdir().unwrap();
    let first_identity = ProjectIdentity::from_working_dir(Some(first_project.path().to_str().unwrap()));
    let second_identity = ProjectIdentity::from_working_dir(Some(second_project.path().to_str().unwrap()));
    let first_dir = local::project_dir_for(&first_identity).unwrap();
    let second_dir = local::project_dir_for(&second_identity).unwrap();
    let db_path = local::storage::coordinator_db_path().unwrap();

    write_canonical_session(
        first_project.path(),
        "local_stays_1",
        BUILD_LOCK_USER,
        BUILD_LOCK_ASSISTANT,
    );
    write_moved_session(first_project.path(), second_project.path(), "local_moved_1");

    let provider = ScriptedProvider::with_texts(vec![stage1_text(), phase2_text()]);
    let cfg = LocalMemoriesConfig {
        min_rollout_idle_hours: 0,
        ..Default::default()
    };
    let first = local::pipeline::run_pipeline(
        &first_identity,
        &first_dir,
        &db_path,
        &cfg,
        local::pipeline::PipelineRunOptions {
            exclude_session_id: None,
            force_phase2: false,
            ignore_idle_filter: true,
            provider_override: Some(&provider),
        },
    )
    .await
    .expect("first project pipeline runs");
    assert_eq!(first.stage1_processed, 1, "the stationary session is summarized");

    let second = local::pipeline::run_pipeline(
        &second_identity,
        &second_dir,
        &db_path,
        &cfg,
        local::pipeline::PipelineRunOptions {
            exclude_session_id: None,
            force_phase2: false,
            ignore_idle_filter: true,
            provider_override: None,
        },
    )
    .await
    .expect("second project pipeline runs");
    assert_eq!(
        second.stage1_processed, 0,
        "a moved session must not enter the new project"
    );
    assert_eq!(second.stage1_failed, 0);

    let conn = local::storage::open_coordinator_db(&db_path).unwrap();
    let outputs = local::storage::list_stage1_outputs(&conn, &first_identity.bank_slug, 10).unwrap();
    let ids: Vec<&str> = outputs.iter().map(|output| output.thread_id.as_str()).collect();
    assert_eq!(ids, vec!["local_stays_1"]);
}

#[tokio::test]
async fn local_uses_only_the_last_project_and_skips_memory_off_ranges() {
    let _home = EnvHomeGuard::new();
    let first_project = tempfile::tempdir().unwrap();
    let second_project = tempfile::tempdir().unwrap();
    let second_identity = ProjectIdentity::from_working_dir(Some(second_project.path().to_str().unwrap()));
    let project_dir = local::project_dir_for(&second_identity).unwrap();
    let db_path = local::storage::coordinator_db_path().unwrap();

    let mut session = Session::create_with_id("local_ranges_1".to_string(), None, None);
    session.working_dir = Some(first_project.path().to_string_lossy().to_string());
    for text in ["PROJECT-A-FIRST", "PROJECT-A-SECOND"] {
        session.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            }],
        );
    }
    session.working_dir = Some(second_project.path().to_string_lossy().to_string());
    session.working_dir_epochs = vec![
        WorkingDirEpoch {
            dir: first_project.path().to_string_lossy().to_string(),
            start_position: 0,
        },
        WorkingDirEpoch {
            dir: second_project.path().to_string_lossy().to_string(),
            start_position: 2,
        },
    ];
    session.memory_off_ranges = vec![MemoryOffRange {
        start_position: 3,
        end_position: Some(4),
    }];
    for text in ["PROJECT-B-KEPT", "MEMORY-OFF-SECRET", "PROJECT-B-FINAL"] {
        session.add_message(
            Role::User,
            vec![ContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            }],
        );
    }
    session.save().expect("session with memory policy saves");

    let provider = ScriptedProvider::scripted_with_texts(vec![stage1_text(), phase2_text()]);
    let dyn_provider: Arc<dyn Provider> = provider.clone();
    let cfg = LocalMemoriesConfig {
        min_rollout_idle_hours: 0,
        ..Default::default()
    };
    let outcome = local::pipeline::run_pipeline(
        &second_identity,
        &project_dir,
        &db_path,
        &cfg,
        local::pipeline::PipelineRunOptions {
            exclude_session_id: None,
            force_phase2: false,
            ignore_idle_filter: true,
            provider_override: Some(&dyn_provider),
        },
    )
    .await
    .expect("local pipeline runs");
    assert_eq!(outcome.stage1_processed, 1);

    let prompts = provider.recorded_prompts();
    let stage1 = prompts
        .iter()
        .find(|prompt| prompt.contains("Session ID: local_ranges_1"))
        .expect("stage1 prompt recorded");
    assert!(stage1.contains("PROJECT-B-KEPT"), "{stage1}");
    assert!(stage1.contains("PROJECT-B-FINAL"), "{stage1}");
    assert!(!stage1.contains("PROJECT-A-FIRST"), "{stage1}");
    assert!(!stage1.contains("PROJECT-A-SECOND"), "{stage1}");
    assert!(!stage1.contains("MEMORY-OFF-SECRET"), "{stage1}");
}

#[tokio::test]
async fn local_rebuild_command_schedules_instead_of_running_now() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let mut app_cfg = Config::default();
    app_cfg.memory.backend = Some(MemoryBackendKind::Local);
    let ctx = SessionMemoryContext {
        session_id: "local_cmd_session".to_string(),
        parent_session_id: None,
        working_dir: Some(project.path().to_string_lossy().to_string()),
        is_protocol_mode: false,
        memory_enabled: true,
        backend_override: None,
        ephemeral: false,
    };
    let reply = handle_slash_command(&ctx, &app_cfg, &["rebuild".to_string()], None)
        .await
        .expect("rebuild command resolves");
    assert!(reply.message.contains("scheduled"), "{}", reply.message);
    let project_dir = local::project_dir_for(&identity).unwrap();
    assert!(project_dir.join(local::SYNC_REQUEST_FILE).is_file());
    assert!(
        !project_dir.join("MEMORY.md").exists(),
        "rebuild must not run the pipeline now"
    );
}

#[tokio::test]
async fn local_stage1_heartbeat_keeps_a_claim_alive() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("coordinator.sqlite");
    let conn = local::storage::open_coordinator_db(&db_path).unwrap();
    assert!(local::storage::try_claim_stage1_lease(&conn, "local_thread_hb", "project", 1, "owner-a", 1).unwrap());
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    local::storage::heartbeat_stage1_lease(&conn, "local_thread_hb", "owner-a", 60).unwrap();
    assert!(
        !local::storage::try_claim_stage1_lease(&conn, "local_thread_hb", "project", 2, "owner-b", 60).unwrap(),
        "a heartbeat must prevent a second worker from claiming the expired lease"
    );
}
