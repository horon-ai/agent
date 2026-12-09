//! Behavioral integration tests for `sharpshooter`, `local`, redaction,
//! and git-worktree shared project bank resolution.

use async_trait::async_trait;
use futures::stream;
use horon_agent_base::config::{Config, LocalMemoriesConfig, MemoryBackendKind, SharpshooterConfig};
use horon_agent_base::memory_backends::{
    ProjectIdentity, SessionMemoryContext, handle_slash_command, local, redact, sharpshooter,
};
use horon_agent_base::message::{Message, StreamEvent, ToolDefinition};
use horon_agent_base::provider::{EventStream, Provider};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

static ENV_LOCK: Mutex<()> = Mutex::new(());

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

/// Scripted mock provider returning either native tool calls or plain text responses.
struct ScriptedProvider {
    responses: Arc<Mutex<VecDeque<Vec<StreamEvent>>>>,
}

impl ScriptedProvider {
    fn with_tool_json(tool_name: &str, payload: serde_json::Value) -> Arc<dyn Provider> {
        let events = vec![
            StreamEvent::ToolUseStart {
                id: "call_1".to_string(),
                name: tool_name.to_string(),
            },
            StreamEvent::ToolInputDelta(payload.to_string()),
            StreamEvent::ToolUseEnd,
        ];
        Arc::new(Self {
            responses: Arc::new(Mutex::new(VecDeque::from([events]))),
        })
    }

    fn with_texts(texts: Vec<String>) -> Arc<dyn Provider> {
        let queue: VecDeque<Vec<StreamEvent>> = texts
            .into_iter()
            .map(|t| vec![StreamEvent::TextDelta(t), StreamEvent::TextDone])
            .collect();
        Arc::new(Self {
            responses: Arc::new(Mutex::new(queue)),
        })
    }
}

#[async_trait]
impl Provider for ScriptedProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        let next = self.responses.lock().unwrap().pop_front().unwrap_or_default();
        Ok(Box::pin(stream::iter(next.into_iter().map(Ok))))
    }

    fn name(&self) -> &'static str {
        "scripted"
    }

    fn model(&self) -> String {
        "scripted-model".to_string()
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self {
            responses: Arc::clone(&self.responses),
        })
    }
}

#[test]
fn redaction_strips_known_tokens_jwts_and_assignments() {
    // Construct synthetic credential shapes dynamically so static secret scanners do not false-positive.
    let aws = format!("{}IOSFODNN7EXAMPLE", "AKIA");
    let gh = format!("{}_{}", "ghp", "1234567890abcdefghijklmnopqrstuvwxyz");
    let npm = format!("{}_{}", "npm", "1234567890abcdefghijklmnopqrstuvwxyz");
    let slack = format!("{}-1234567890-abcdef123456", "xoxb");
    let google = format!("{}SyDaGmWKa4JsXZ-HjGw7ISLn_3namBGewQe", "AIza");
    let jwt = format!(
        "{}.{}.{}",
        "eyJhbGciOiJIUzI1NiJ9", "eyJzdWIiOiIxMjM0NTY3ODkwIn0", "SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c"
    );
    let raw =
        format!("aws={aws} gh={gh} npm={npm} slack={slack} google={google} jwt={jwt} password=SuperSecretValue1234");
    let clean = redact::redact_memory_secrets(&raw);
    assert!(!clean.contains(&aws), "{clean}");
    assert!(!clean.contains(&gh[..14]), "{clean}");
    assert!(!clean.contains(&npm[..14]), "{clean}");
    assert!(!clean.contains(&slack[..15]), "{clean}");
    assert!(!clean.contains(&google[..14]), "{clean}");
    assert!(!clean.contains("eyJhbGciOiJIUzI1NiJ9"), "{clean}");
    assert!(!clean.contains("SuperSecretValue1234"), "{clean}");
}

#[test]
fn linked_git_worktree_shares_primary_project_bank_slug() {
    let tmp = tempfile::tempdir().unwrap();
    let repo_root = tmp.path().join("my-repo");
    let dot_git = repo_root.join(".git");
    let wt_gitdir = dot_git.join("worktrees").join("feat-branch");
    let wt_dir = tmp.path().join("my-repo-wt");
    std::fs::create_dir_all(&wt_gitdir).unwrap();
    std::fs::create_dir_all(&wt_dir).unwrap();
    std::fs::write(wt_gitdir.join("commondir"), "../..\n").unwrap();
    std::fs::write(wt_dir.join(".git"), format!("gitdir: {}\n", wt_gitdir.display())).unwrap();

    let main_id = ProjectIdentity::from_working_dir(Some(repo_root.to_str().unwrap()));
    let wt_id = ProjectIdentity::from_working_dir(Some(wt_dir.to_str().unwrap()));
    assert_eq!(main_id.bank_slug, wt_id.bank_slug);
    assert_eq!(main_id.label, "my-repo");
    assert_eq!(wt_id.label, "my-repo");
}

#[tokio::test]
async fn sharpshooter_extract_evidence_gate_consolidation_cap_wipe_refusal_and_slash_commands() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let cfg = SharpshooterConfig::default();

    // Slash commands and short prompts are rejected before hitting the model.
    assert!(!sharpshooter::extract::prompt_qualifies("/memory stats", &cfg));
    assert!(!sharpshooter::extract::prompt_qualifies("short text", &cfg));

    let prompt = "Always run sqlite with WAL mode and never expose raw API tokens in logs.";
    // Provider returns 1 verified delta + 1 fabricated delta whose evidence is NOT a verbatim substring.
    let extract_provider = ScriptedProvider::with_tool_json(
        "record_deltas",
        json!({
            "deltas": [
                {
                    "kind": "architecture_decision",
                    "statement": "Use SQLite WAL mode with token AKIAIOSFODNN7EXAMPLE redacted",
                    "source": "explicit_user",
                    "evidence": "Always run sqlite with WAL mode",
                    "friction": { "corrective": false, "regression": true, "subtle": true }
                },
                {
                    "kind": "style_decision",
                    "statement": "Fabricated rule",
                    "source": "explicit_user",
                    "evidence": "this text is not in the prompt at all",
                    "friction": { "corrective": false, "regression": false, "subtle": true }
                }
            ]
        }),
    );

    let deltas = sharpshooter::extract::extract_deltas_with_provider(&extract_provider, &cfg, prompt, None, None)
        .await
        .expect("extraction succeeds");
    assert_eq!(deltas.len(), 1, "fabricated evidence delta must be rejected");
    assert!(
        !deltas[0].statement.contains("AKIAIOSFODNN7EXAMPLE"),
        "secrets must be redacted before queueing"
    );

    let bank_dir = sharpshooter::bank_dir_for(&identity).unwrap();
    let queued_n = sharpshooter::enqueue_deltas(&bank_dir, "sess-1", &deltas).unwrap();
    assert_eq!(queued_n, 1);

    // `/memory queue` lists pending deltas.
    let mut app_cfg = Config::default();
    app_cfg.memory.backend = Some(MemoryBackendKind::Sharpshooter);
    let ctx = SessionMemoryContext {
        session_id: "sess-1".to_string(),
        parent_session_id: None,
        working_dir: Some(project.path().to_string_lossy().to_string()),
        is_protocol_mode: false,
        memory_enabled: true,
        backend_override: None,
        ephemeral: false,
    };
    let q_reply = handle_slash_command(&ctx, &app_cfg, &["queue".to_string()], None)
        .await
        .unwrap();
    assert!(q_reply.message.contains("1 pending delta"), "{}", q_reply.message);

    // Consolidate with >120 lines in architecture.md -> must enforce 120-line hard cap and delete queue.
    let huge_arch: String = (1..=140).map(|i| format!("- line {i}\n")).collect();
    let consolidate_provider = ScriptedProvider::with_tool_json(
        "replace_memory_files",
        json!({
            "architecture": huge_arch,
            "product": "- Keep CLI headless\n",
            "style": ""
        }),
    );
    let outcome = sharpshooter::consolidate::run_consolidation(
        &bank_dir,
        &identity.primary_root,
        &cfg,
        true,
        Some(&consolidate_provider),
    )
    .await
    .expect("consolidation succeeds");
    assert!(outcome.ran);
    assert_eq!(outcome.deltas_consumed, 1);
    assert_eq!(outcome.files_written, 2);

    let arch_written = std::fs::read_to_string(bank_dir.join("architecture.md")).unwrap();
    assert_eq!(
        arch_written.lines().count(),
        sharpshooter::consolidate::MAX_LINES_PER_FILE
    );
    assert!(sharpshooter::consolidate::list_queued_files(&bank_dir).is_empty());

    // Prompt injection includes architecture and product.
    let injected = sharpshooter::build_developer_instructions(&identity, &cfg).expect("developer instructions present");
    assert!(injected.contains("## architecture"));
    assert!(injected.contains("## product"));
    assert!(!injected.contains("## style"));

    // All-empty overwrite against non-empty files MUST be refused!
    sharpshooter::enqueue_deltas(&bank_dir, "sess-2", &deltas).unwrap();
    let wipe_provider = ScriptedProvider::with_tool_json(
        "replace_memory_files",
        json!({ "architecture": "", "product": "", "style": "" }),
    );
    let wipe_err = sharpshooter::consolidate::run_consolidation(
        &bank_dir,
        &identity.primary_root,
        &cfg,
        true,
        Some(&wipe_provider),
    )
    .await
    .expect_err("all-empty overwrite must be refused");
    assert!(wipe_err.to_string().contains("refused to overwrite"), "{wipe_err}");
    assert!(bank_dir.join("architecture.md").exists());

    // `/memory clear` removes files, queue, and state.
    let cleared = handle_slash_command(&ctx, &app_cfg, &["clear".to_string()], None)
        .await
        .unwrap();
    assert!(cleared.refresh_prompt);
    assert!(!bank_dir.join("architecture.md").exists());
}

#[tokio::test]
async fn local_backend_phase1_phase2_learned_cap_and_memory_root_url_guard() {
    let home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let project_dir = local::project_dir_for(&identity).unwrap();
    let db_path = local::storage::coordinator_db_path().unwrap();

    // Seed a completed persisted session under HORON_HOME/sessions/ matching this project.
    let sessions_dir = home.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let session_file = sessions_dir.join("sess_past_1.json");
    std::fs::write(
        &session_file,
        serde_json::to_string_pretty(&json!({
            "id": "sess_past_1",
            "working_dir": project.path().to_string_lossy(),
            "messages": [
                { "role": "user", "content": "Please configure the build lock so parallel cargo runs do not fight over target/." },
                { "role": "assistant", "content": "Always wrap cargo commands with ~/.local/bin/build-lock to serialize target directory writes." }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    // Pre-create a stale generated skill folder to verify Phase 2 prunes stale skills while keeping learned.md.
    std::fs::create_dir_all(project_dir.join("skills").join("obsolete-skill")).unwrap();
    std::fs::write(
        project_dir.join("skills").join("obsolete-skill").join("SKILL.md"),
        "old",
    )
    .unwrap();

    // Record learned lessons (deduped + secret redacted).
    let (_, count1) = local::record_learned_lesson(
        &identity,
        "Wrap cargo calls in build-lock; never log ghp_1234567890abcdefghijklmnopqrstuvwxyz",
        Some("build setup"),
    )
    .unwrap();
    let (_, count2) = local::record_learned_lesson(
        &identity,
        "Wrap cargo calls in build-lock; never log ghp_1234567890abcdefghijklmnopqrstuvwxyz",
        Some("build setup"),
    )
    .unwrap();
    assert_eq!(count1, 1);
    assert_eq!(count2, 1, "duplicate lessons must deduplicate");

    let provider = ScriptedProvider::with_texts(vec![
        json!({
            "rollout_slug": "build-lock-setup",
            "rollout_summary": "Established build-lock wrapper for cargo commands.",
            "raw_memory": "- Wrap cargo commands with ~/.local/bin/build-lock."
        })
        .to_string(),
        json!({
            "memory_md": "# Project Memory\n- Wrap cargo commands with build-lock.",
            "memory_summary": "- Always wrap cargo with build-lock.",
            "skills": [
                { "name": "cargo-build-lock", "content": "---\nname: cargo-build-lock\n---\nUse build-lock." }
            ]
        })
        .to_string(),
    ]);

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
            exclude_session_id: Some("sess_active_current"),
            force_phase2: false,
            ignore_idle_filter: true,
            provider_override: Some(&provider),
        },
    )
    .await
    .expect("local pipeline runs");
    assert_eq!(outcome.stage1_processed, 1);
    assert!(outcome.phase2_ran);
    assert_eq!(outcome.skills_written, 1);

    assert!(!project_dir.join("skills").join("obsolete-skill").exists());
    assert!(
        project_dir
            .join("skills")
            .join("cargo-build-lock")
            .join("SKILL.md")
            .is_file()
    );
    assert!(project_dir.join("learned.md").is_file());

    let guidance = local::build_developer_instructions(&identity, &cfg).expect("guidance rendered");
    assert!(guidance.contains("# Memory Guidance"));
    assert!(guidance.contains("memory://root"));
    assert!(guidance.contains("build-lock"));
    assert!(!guidance.contains("ghp_1234567890"));

    // memory://root listing, reading, and path traversal refusal.
    let listing = local::read_memory_url(&identity, "root").unwrap();
    assert!(listing.contains("memory://root/MEMORY.md"));
    assert!(listing.contains("memory://root/skills/cargo-build-lock/SKILL.md"));
    let skill_doc = local::read_memory_url(&identity, "root/skills/cargo-build-lock/SKILL.md").unwrap();
    assert!(skill_doc.contains("Use build-lock."));
    let traversal =
        local::read_memory_url(&identity, "root/../../etc/passwd").expect_err("path traversal must be refused");
    assert!(traversal.to_string().contains("Refused path traversal"), "{traversal}");
}
