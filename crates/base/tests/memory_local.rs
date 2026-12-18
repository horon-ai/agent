//! Local memory backend integration tests: sync scheduling, regeneration
//! preservation, learned.md handling, payload trimming, model selection, lease
//! heartbeat, and memory:// reads.

use async_trait::async_trait;
use futures::stream;
use horon_agent_base::config::{Config, LocalMemoriesConfig};
use horon_agent_base::memory_backends::{ProjectIdentity, local};
use horon_agent_base::message::{ContentBlock, Message, Role, StreamEvent, ToolDefinition};
use horon_agent_base::provider::{EventStream, Provider};
use horon_agent_base::session::Session;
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
