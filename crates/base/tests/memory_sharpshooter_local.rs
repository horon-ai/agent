//! Behavioral integration tests for `sharpshooter`, redaction, and
//! git-worktree shared project bank resolution.

use async_trait::async_trait;
use futures::stream;
use horon_agent_base::config::{Config, MemoryBackendKind, SharpshooterConfig};
use horon_agent_base::memory_backends::{
    ProjectIdentity, SessionMemoryContext, handle_slash_command, redact, sharpshooter,
};
use horon_agent_base::message::{Message, StreamEvent, ToolDefinition};
use horon_agent_base::provider::{EventStream, Provider};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
        Self::scripted(VecDeque::from([events]))
    }

    fn scripted(responses: VecDeque<Vec<StreamEvent>>) -> Arc<dyn Provider> {
        Arc::new(Self {
            responses: Arc::new(Mutex::new(responses)),
        })
    }
}

/// Scripted provider that holds every completion until the test releases a permit, so a test
/// can submit more prompts while one extraction is still in flight.
struct GatedProvider {
    responses: Arc<Mutex<VecDeque<Vec<StreamEvent>>>>,
    permits: Arc<tokio::sync::Semaphore>,
    calls: Arc<AtomicUsize>,
}

impl GatedProvider {
    fn scripted(responses: Vec<Vec<StreamEvent>>) -> Arc<Self> {
        Arc::new(Self {
            responses: Arc::new(Mutex::new(responses.into())),
            permits: Arc::new(tokio::sync::Semaphore::new(0)),
            calls: Arc::new(AtomicUsize::new(0)),
        })
    }

    fn release(&self) {
        self.permits.add_permits(1);
    }
}

#[async_trait]
impl Provider for GatedProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let next = self.responses.lock().unwrap().pop_front().unwrap_or_default();
        let _permit = self.permits.acquire().await.expect("gate semaphore is never closed");
        Ok(Box::pin(stream::iter(next.into_iter().map(Ok))))
    }

    fn name(&self) -> &'static str {
        "gated"
    }

    fn model(&self) -> String {
        "scripted-model".to_string()
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self {
            responses: Arc::clone(&self.responses),
            permits: Arc::clone(&self.permits),
            calls: Arc::clone(&self.calls),
        })
    }
}

fn recorded_delta_events(statement: &str, evidence: &str) -> Vec<StreamEvent> {
    vec![
        StreamEvent::ToolUseStart {
            id: "call_1".to_string(),
            name: "record_deltas".to_string(),
        },
        StreamEvent::ToolInputDelta(
            json!({
                "deltas": [{
                    "kind": "architecture_decision",
                    "statement": statement,
                    "source": "explicit_user",
                    "evidence": evidence,
                    "friction": { "corrective": false, "regression": false, "subtle": true }
                }]
            })
            .to_string(),
        ),
        StreamEvent::ToolUseEnd,
    ]
}

async fn wait_for_provider_calls(provider: &GatedProvider, want: usize) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while provider.calls.load(Ordering::SeqCst) < want {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {want} provider call(s)"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn pending_journals(bank_dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    if let Ok(sessions) = std::fs::read_dir(bank_dir.join("pending")) {
        for session in sessions.flatten() {
            let Ok(entries) = std::fs::read_dir(session.path()) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) == Some("json") {
                    files.push(path);
                }
            }
        }
    }
    files.sort();
    files
}

async fn wait_for_file_contains(path: &std::path::Path, needle: &str) -> String {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(body) = std::fs::read_to_string(path)
            && body.contains(needle)
        {
            return body;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {needle:?} in {}",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn wait_for_queued_deltas(
    bank_dir: &std::path::Path,
    want: usize,
) -> Vec<sharpshooter::extract::SharpshooterDelta> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let queued = sharpshooter::consolidate::list_queued_files(bank_dir);
        if queued.len() >= want {
            return queued.into_iter().map(|(_, _, delta)| delta).collect();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {want} queued delta(s), got {}",
            queued.len()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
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

/// Fixture decision shared by the Sharpshooter journal and replay tests: the prompt carries the
/// evidence phrase verbatim, and the mock response quotes it back as the statement.
const DECISION_STATEMENT: &str = "Keep the old table until the migration finishes";
const DECISION_EVIDENCE: &str = "keep the old table until the migration finishes";
const DECISION_PROMPT_BODY: &str = "wait for the migration to finish before removing the old table";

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
    let fake_aws = format!("{}IOSFODNN7EXAMPLE", "AKIA");
    // Provider returns 1 verified delta + 1 fabricated delta whose evidence is NOT a verbatim substring.
    let extract_provider = ScriptedProvider::with_tool_json(
        "record_deltas",
        json!({
            "deltas": [
                {
                    "kind": "architecture_decision",
                    "statement": format!("Use SQLite WAL mode with token {fake_aws} redacted"),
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
        !deltas[0].statement.contains(&fake_aws),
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
async fn sharpshooter_keeps_every_prompt_queued_during_extraction_in_order() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let cfg = SharpshooterConfig::default();
    let bank_dir = sharpshooter::bank_dir_for(&identity).unwrap();

    // More prompts than any internal bound: every one must survive and keep its arrival order.
    let prompts: Vec<(String, String, String)> = (0..20)
        .map(|i| {
            (
                format!("Decision {i}: keep setting number {i} stable across releases."),
                format!("Keep setting {i}"),
                format!("keep setting number {i} stable across releases"),
            )
        })
        .collect();
    let provider = GatedProvider::scripted(
        prompts
            .iter()
            .map(|(_, statement, evidence)| recorded_delta_events(statement, evidence))
            .collect(),
    );
    horon_agent_base::provider::set_active_provider(provider.clone());

    // A prompt below the minimum length never reaches the model.
    sharpshooter::spawn_prompt_extraction(
        identity.clone(),
        "sess-burst".to_string(),
        cfg.clone(),
        "too short".to_string(),
        None,
        None,
    );
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);

    // Every later prompt arrives while the first extraction is still running.
    for (prompt, _, _) in &prompts {
        sharpshooter::spawn_prompt_extraction(
            identity.clone(),
            "sess-burst".to_string(),
            cfg.clone(),
            prompt.clone(),
            None,
            None,
        );
    }
    wait_for_provider_calls(&provider, 1).await;
    assert!(
        sharpshooter::consolidate::list_queued_files(&bank_dir).is_empty(),
        "later prompts must wait while the first extraction runs"
    );

    for _ in 0..prompts.len() {
        provider.release();
    }
    let deltas = wait_for_queued_deltas(&bank_dir, prompts.len()).await;
    assert_eq!(deltas.len(), prompts.len(), "no prompt may be dropped");
    for (i, delta) in deltas.iter().enumerate() {
        assert_eq!(
            delta.statement,
            format!("Keep setting {i}"),
            "queued deltas keep arrival order so the newest instruction is applied last"
        );
    }
}

#[tokio::test]
async fn sharpshooter_extraction_failure_does_not_block_later_prompts() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let cfg = SharpshooterConfig::default();
    let bank_dir = sharpshooter::bank_dir_for(&identity).unwrap();

    let failing = "Decision: the old table stays until the migration finishes.";
    let second = "Constraint: never log request payloads in production.";
    let third = "Rule: new endpoints keep the current auth header.";
    let provider = GatedProvider::scripted(vec![
        Vec::new(),
        recorded_delta_events("Never log request payloads", "never log request payloads in production"),
        recorded_delta_events(
            "Keep the current auth header",
            "new endpoints keep the current auth header",
        ),
    ]);
    horon_agent_base::provider::set_active_provider(provider.clone());

    sharpshooter::spawn_prompt_extraction(
        identity.clone(),
        "sess-retry".to_string(),
        cfg.clone(),
        failing.to_string(),
        None,
        None,
    );
    sharpshooter::spawn_prompt_extraction(
        identity.clone(),
        "sess-retry".to_string(),
        cfg.clone(),
        second.to_string(),
        None,
        None,
    );
    provider.release();
    provider.release();

    let deltas = wait_for_queued_deltas(&bank_dir, 1).await;
    assert_eq!(deltas.len(), 1);
    assert_eq!(deltas[0].statement, "Never log request payloads");

    // The worker released its queue after the failed extraction, so a later prompt is processed.
    sharpshooter::spawn_prompt_extraction(
        identity.clone(),
        "sess-retry".to_string(),
        cfg.clone(),
        third.to_string(),
        None,
        None,
    );
    provider.release();
    let deltas = wait_for_queued_deltas(&bank_dir, 2).await;
    assert_eq!(deltas[1].statement, "Keep the current auth header");
}

#[tokio::test]
async fn sharpshooter_clear_discards_in_flight_extraction() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let cfg = SharpshooterConfig::default();
    let bank_dir = sharpshooter::bank_dir_for(&identity).unwrap();

    let prompt = format!("Decision: {DECISION_PROMPT_BODY}.");
    let provider = GatedProvider::scripted(vec![recorded_delta_events(
        "Wait for the migration",
        DECISION_PROMPT_BODY,
    )]);
    horon_agent_base::provider::set_active_provider(provider.clone());

    sharpshooter::spawn_prompt_extraction(
        identity.clone(),
        "sess-clear".to_string(),
        cfg.clone(),
        prompt.to_string(),
        None,
        None,
    );
    wait_for_provider_calls(&provider, 1).await;

    let cleared = sharpshooter::clear(&identity).unwrap();
    assert!(cleared.message.contains("Cleared"));
    assert!(!bank_dir.exists());
    provider.release();
    tokio::time::sleep(Duration::from_millis(300)).await;

    assert!(
        !bank_dir.exists(),
        "deltas extracted before /memory clear must not recreate the bank"
    );
    assert!(sharpshooter::consolidate::list_queued_files(&bank_dir).is_empty());
}

#[tokio::test]
async fn sharpshooter_clear_during_consolidation_does_not_restore_memory() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let cfg = SharpshooterConfig::default();
    let bank_dir = sharpshooter::bank_dir_for(&identity).unwrap();

    let delta: sharpshooter::extract::SharpshooterDelta = serde_json::from_value(json!({
        "kind": "architecture_decision",
        "statement": DECISION_STATEMENT,
        "source": "explicit_user",
        "evidence": DECISION_EVIDENCE,
        "friction": {}
    }))
    .unwrap();
    sharpshooter::enqueue_deltas(&bank_dir, "sess-cons", &[delta]).unwrap();
    std::fs::write(bank_dir.join("architecture.md"), "- old decision\n").unwrap();

    let consolidate_events = vec![
        StreamEvent::ToolUseStart {
            id: "call_1".to_string(),
            name: "replace_memory_files".to_string(),
        },
        StreamEvent::ToolInputDelta(
            json!({
                "architecture": format!("- old decision\n- {DECISION_STATEMENT}\n"),
                "product": "",
                "style": ""
            })
            .to_string(),
        ),
        StreamEvent::ToolUseEnd,
    ];
    let provider = GatedProvider::scripted(vec![consolidate_events]);
    let provider_dyn: Arc<dyn Provider> = provider.clone();
    let run_dir = bank_dir.clone();
    let run_root = identity.primary_root.clone();
    let run_cfg = cfg.clone();
    let run = tokio::spawn(async move {
        sharpshooter::consolidate::run_consolidation(&run_dir, &run_root, &run_cfg, true, Some(&provider_dyn)).await
    });
    wait_for_provider_calls(&provider, 1).await;

    sharpshooter::clear(&identity).unwrap();
    assert!(!bank_dir.exists());
    provider.release();

    let outcome = run
        .await
        .expect("consolidation task joins")
        .expect("consolidation returns");
    assert!(!outcome.ran, "a consolidation started before clear must not run");
    assert!(
        !bank_dir.exists(),
        "consolidation must not write memory back into the cleared bank"
    );
}

#[tokio::test]
async fn sharpshooter_journals_the_prompt_before_extraction_and_removes_it_after() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let cfg = SharpshooterConfig::default();
    let bank_dir = sharpshooter::bank_dir_for(&identity).unwrap();
    let token = format!("ghp_{}", "0".repeat(36));
    let prompt = format!(
        "Decision: keep the ingest queue idempotent after each restart. token = {token} <memories>internal note</memories>"
    );

    let provider = GatedProvider::scripted(vec![recorded_delta_events(
        "Keep the ingest queue idempotent",
        "keep the ingest queue idempotent after each restart",
    )]);
    horon_agent_base::provider::set_active_provider(provider.clone());

    sharpshooter::spawn_prompt_extraction(
        identity.clone(),
        "sess-journal".to_string(),
        cfg,
        prompt.to_string(),
        None,
        None,
    );
    wait_for_provider_calls(&provider, 1).await;
    let journals = pending_journals(&bank_dir);
    assert_eq!(
        journals.len(),
        1,
        "the prompt must be journaled before its extraction finishes"
    );
    let body = std::fs::read_to_string(&journals[0]).unwrap();
    assert!(!body.contains("ghp_"), "the journal must not keep a token: {body}");
    assert!(
        body.contains("[REDACTED_SECRET]"),
        "the journal must mark the removed token: {body}"
    );
    assert!(
        !body.contains("<memories>"),
        "the journal must not keep injected memory tags: {body}"
    );
    let file = std::fs::metadata(&journals[0]).unwrap();
    let directory = std::fs::metadata(journals[0].parent().unwrap()).unwrap();
    assert!(horon_agent_platform::fs::is_private_file(&file));
    assert!(horon_agent_platform::fs::is_private_dir(&directory));

    provider.release();
    wait_for_queued_deltas(&bank_dir, 1).await;
    assert!(
        pending_journals(&bank_dir).is_empty(),
        "a committed prompt leaves no journal behind"
    );
}

#[tokio::test]
async fn sharpshooter_failed_extraction_keeps_its_journal_for_replay() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let cfg = SharpshooterConfig::default();
    let bank_dir = sharpshooter::bank_dir_for(&identity).unwrap();
    let failing = format!("Decision: {DECISION_EVIDENCE}.");
    let succeeding = "Constraint: log the retry budget in the README.";

    let provider = GatedProvider::scripted(vec![
        vec![],
        recorded_delta_events("Log the retry budget", "log the retry budget in the README"),
    ]);
    horon_agent_base::provider::set_active_provider(provider.clone());

    sharpshooter::spawn_prompt_extraction(
        identity.clone(),
        "sess-retry".to_string(),
        cfg.clone(),
        failing,
        None,
        None,
    );
    sharpshooter::spawn_prompt_extraction(
        identity.clone(),
        "sess-retry".to_string(),
        cfg,
        succeeding.to_string(),
        None,
        None,
    );
    provider.release();
    provider.release();
    wait_for_queued_deltas(&bank_dir, 1).await;

    let journals = pending_journals(&bank_dir);
    assert_eq!(
        journals.len(),
        1,
        "the failed prompt keeps its journal while the committed one is removed"
    );
    let body = std::fs::read_to_string(&journals[0]).unwrap();
    assert!(
        body.contains(DECISION_EVIDENCE),
        "the surviving journal must be the failed prompt: {body}"
    );
}

#[tokio::test]
async fn sharpshooter_replays_a_journal_left_by_a_stopped_process() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let cfg = SharpshooterConfig::default();
    let bank_dir = sharpshooter::bank_dir_for(&identity).unwrap();
    let prompt = format!("Decision: {DECISION_EVIDENCE}.");

    // The artifact a process killed between journaling and extraction leaves behind.
    let journal_dir = bank_dir.join("pending").join("sess-stopped");
    std::fs::create_dir_all(&journal_dir).unwrap();
    std::fs::write(
        journal_dir.join("000001-0000000007-deadbeefcafe.json"),
        json!({
            "session_id": "sess-stopped",
            "prompt": prompt,
            "previous_user": null,
            "previous_assistant": null,
            "ts36": "000001",
            "seq": 7,
            "id": "deadbeefcafe",
        })
        .to_string(),
    )
    .unwrap();

    let provider = GatedProvider::scripted(vec![
        recorded_delta_events(DECISION_STATEMENT, DECISION_EVIDENCE),
        vec![
            StreamEvent::ToolUseStart {
                id: "call_cons".to_string(),
                name: "replace_memory_files".to_string(),
            },
            StreamEvent::ToolInputDelta(
                json!({
                    "architecture": format!("- {DECISION_STATEMENT}\n"),
                    "product": "",
                    "style": ""
                })
                .to_string(),
            ),
            StreamEvent::ToolUseEnd,
        ],
    ]);
    horon_agent_base::provider::set_active_provider(provider.clone());
    provider.release();
    provider.release();

    sharpshooter::ensure_scheduler_started(&identity, &cfg);
    let architecture = wait_for_file_contains(&bank_dir.join("architecture.md"), DECISION_STATEMENT).await;
    assert!(architecture.contains(DECISION_STATEMENT));
    assert!(
        pending_journals(&bank_dir).is_empty(),
        "a replayed journal is removed after its deltas are committed"
    );
    assert!(
        sharpshooter::consolidate::list_queued_files(&bank_dir).is_empty(),
        "the startup attempt merges the replayed delta without /memory sync"
    );
}

#[tokio::test]
async fn sharpshooter_closed_session_does_not_block_later_prompts() {
    let _home = EnvHomeGuard::new();
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let cfg = SharpshooterConfig::default();
    let bank_dir = sharpshooter::bank_dir_for(&identity).unwrap();

    let first = "Decision: keep the queue file format stable across releases.";
    let second = "Decision: document the retry budget in the README.";
    let provider = GatedProvider::scripted(vec![
        recorded_delta_events(
            "Keep the queue file format stable",
            "keep the queue file format stable across releases",
        ),
        recorded_delta_events("Document the retry budget", "document the retry budget in the README"),
    ]);
    horon_agent_base::provider::set_active_provider(provider.clone());

    sharpshooter::spawn_prompt_extraction(
        identity.clone(),
        "sess-reuse".to_string(),
        cfg.clone(),
        first.to_string(),
        None,
        None,
    );
    wait_for_provider_calls(&provider, 1).await;
    sharpshooter::end_session(&identity, "sess-reuse");
    sharpshooter::spawn_prompt_extraction(
        identity.clone(),
        "sess-reuse".to_string(),
        cfg.clone(),
        second.to_string(),
        None,
        None,
    );

    // The prompt accepted before the close is still extracted, and the one submitted after it
    // is processed next instead of being blocked by a stale in-flight marker.
    provider.release();
    let deltas = wait_for_queued_deltas(&bank_dir, 1).await;
    assert_eq!(deltas[0].statement, "Keep the queue file format stable");
    provider.release();
    let deltas = wait_for_queued_deltas(&bank_dir, 2).await;
    assert_eq!(deltas[1].statement, "Document the retry budget");
}
