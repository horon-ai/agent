//! A spawn's `SpawnExtras` reaches the child: an allow list narrows the child
//! registry and never widens it.

use crate::agent::Agent;
use crate::provider::Provider;
use crate::server::comm_session::{SpawnExtras, spawn_swarm_agent};
use crate::server::comm_worktree::{IsoApply, Isolation};
use crate::tool::Registry;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use tokio::sync::{Mutex, RwLock, broadcast};

/// A definition's allow list reaches the child registry and nothing widens it.
#[tokio::test]
async fn allow_list_spawn_narrows_the_child_registry() {
    let _env = crate::storage::lock_test_env();
    let temp = tempfile::TempDir::new().unwrap();
    let previous = std::env::var_os("HORON_HOME");
    crate::env::set_var("HORON_HOME", temp.path());

    let provider: Arc<dyn Provider> = Arc::new(super::MockProvider);
    let registry = Registry::new(provider.clone()).await;
    let mut session = crate::session::Session::create_with_id("narrow_coord".to_string(), None, None);
    session.model = Some("mock".to_string());
    session.working_dir = Some(temp.path().to_string_lossy().into_owned());
    let agent = Agent::new_with_session(provider.clone(), registry, session, None);
    let sessions = Arc::new(RwLock::new(HashMap::from([(
        "narrow_coord".to_string(),
        Arc::new(Mutex::new(agent)),
    )])));
    let state = crate::server::SwarmState::new(HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new());
    let mcp = Arc::new(crate::mcp::SharedMcpPool::new(crate::mcp::McpConfig::default()));

    let child_id = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        spawn_swarm_agent(
            "narrow_coord",
            "narrow-swarm",
            Some(temp.path().to_string_lossy().into_owned()),
            Some("read only".to_string()),
            Some(crate::config::SwarmSpawnMode::Headless),
            None,
            None,
            Some("narrow child".into()),
            Isolation::None,
            IsoApply::Apply,
            SpawnExtras {
                output_schema: None,
                allowed_tools: Some(vec!["read".to_string(), "ls".to_string()]),
                source_session: None,
                shared_context: None,
            },
            &sessions,
            &Arc::new(RwLock::new(String::new())),
            &provider,
            &state.members,
            &state.swarms_by_id,
            &state.coordinators,
            &state.plans,
            &Arc::new(RwLock::new(std::collections::VecDeque::new())),
            &Arc::new(AtomicU64::new(0)),
            &broadcast::channel(16).0,
            &mcp,
            &Arc::new(RwLock::new(HashMap::new())),
        ),
    )
    .await
    .expect("the narrow spawn must not block")
    .expect("the narrow spawn succeeds");

    let child = sessions.read().await.get(&child_id).cloned().unwrap();
    {
        let child_guard = child.lock().await;
        let advertised = child_guard.tool_definitions_for_debug().await;
        let names: Vec<&str> = advertised.iter().map(|definition| definition.name.as_str()).collect();
        assert!(names.contains(&"read"), "read must stay reachable: {names:?}");
        assert!(names.contains(&"ls"), "ls must stay reachable: {names:?}");
        assert!(
            !names.contains(&"bash"),
            "a tool outside the definition's list must not be advertised: {names:?}"
        );
        assert!(
            !names.contains(&"write"),
            "a tool outside the definition's list must not be advertised: {names:?}"
        );
    }

    if let Some(previous) = previous {
        crate::env::set_var("HORON_HOME", previous);
    } else {
        crate::env::remove_var("HORON_HOME");
    }
}

/// A sandboxed store plus the caller whose spawn tree the consult rule uses.
struct ConsultSandbox {
    dir: tempfile::TempDir,
    _guard: std::sync::MutexGuard<'static, ()>,
    previous: Option<std::ffi::OsString>,
    sessions: Arc<RwLock<HashMap<String, Arc<Mutex<Agent>>>>>,
    provider: Arc<dyn Provider>,
}

impl ConsultSandbox {
    async fn new() -> Self {
        Self::with_provider(Arc::new(super::MockProvider)).await
    }

    async fn with_provider(provider: Arc<dyn Provider>) -> Self {
        let guard = crate::storage::lock_test_env();
        let dir = tempfile::TempDir::new().unwrap();
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", dir.path());
        crate::storage::create_store_dir(&dir.path().join("sessions"), false).expect("sessions dir");

        let registry = Registry::new(provider.clone()).await;
        let mut session = crate::session::Session::create_with_id("consult_coord".to_string(), None, None);
        session.model = Some("mock".to_string());
        session.working_dir = Some(dir.path().to_string_lossy().into_owned());
        let agent = Agent::new_with_session(provider.clone(), registry, session, None);
        let sessions = Arc::new(RwLock::new(HashMap::from([(
            "consult_coord".to_string(),
            Arc::new(Mutex::new(agent)),
        )])));
        Self {
            dir,
            _guard: guard,
            previous,
            sessions,
            provider,
        }
    }

    fn home(&self) -> &std::path::Path {
        self.dir.path()
    }

    /// A stored session with one visible message. `parent` decides its tree.
    fn saved_session(&self, parent: Option<String>, text: &str) -> crate::session::Session {
        let mut session = crate::session::Session::create(parent, None);
        session.add_message(
            crate::message::Role::Assistant,
            vec![crate::message::ContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            }],
        );
        session.save().expect("save the fixture session");
        session
    }

    async fn spawn_consult(&self, source_session: String) -> anyhow::Result<String> {
        let state = crate::server::SwarmState::new(HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new());
        let mcp = Arc::new(crate::mcp::SharedMcpPool::new(crate::mcp::McpConfig::default()));
        let (event_tx, _) = broadcast::channel(16);
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            spawn_swarm_agent(
                "consult_coord",
                "consult-swarm",
                Some(self.home().to_string_lossy().into_owned()),
                Some("What did the source conclude?".to_string()),
                Some(crate::config::SwarmSpawnMode::Headless),
                None,
                None,
                Some("consult".into()),
                Isolation::None,
                IsoApply::Apply,
                // Deliberately the whole profile: the server must narrow the
                // tools itself for a consult.
                SpawnExtras {
                    output_schema: None,
                    allowed_tools: None,
                    source_session: Some(source_session),
                    shared_context: None,
                },
                &self.sessions,
                &Arc::new(RwLock::new(String::new())),
                &self.provider,
                &state.members,
                &state.swarms_by_id,
                &state.coordinators,
                &state.plans,
                &Arc::new(RwLock::new(std::collections::VecDeque::new())),
                &Arc::new(AtomicU64::new(0)),
                &event_tx,
                &mcp,
                &Arc::new(RwLock::new(HashMap::new())),
            ),
        )
        .await
        .expect("the consult spawn must not block")
    }
}

impl Drop for ConsultSandbox {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(previous) => crate::env::set_var("HORON_HOME", previous),
            None => crate::env::remove_var("HORON_HOME"),
        }
    }
}

/// Every stored file of one session, path-sorted, so a comparison sees any
/// rewrite of the source's bytes.
fn stored_bytes(home: &std::path::Path, session_id: &str) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    let mut stack = vec![home.join("sessions").join(session_id)];
    while let Some(next) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&next) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                files.push((path.clone(), std::fs::read(&path).expect("read a stored file")));
            }
        }
    }
    files.sort();
    files
}

/// A consult child starts from a copy of the source transcript, can only read,
/// and leaves the source's stored bytes untouched.
#[tokio::test]
async fn consult_spawn_forks_the_source_and_restricts_the_child() {
    let sandbox = ConsultSandbox::new().await;
    let source = sandbox.saved_session(Some("consult_coord".to_string()), "the source transcript marker");
    let before = stored_bytes(sandbox.home(), &source.id);
    assert!(!before.is_empty(), "the fixture source must be on disk before the fork");

    let child_id = sandbox
        .spawn_consult(source.id.clone())
        .await
        .expect("the consult spawns");
    let child = sandbox
        .sessions
        .read()
        .await
        .get(&child_id)
        .cloned()
        .expect("the child is registered");

    {
        let child_guard = child.lock().await;
        let child_session = child_guard.session_for_split();
        assert_eq!(
            child_session.parent_id.as_deref(),
            Some(source.id.as_str()),
            "a consult child is a fork of the source, not a plain child of the caller"
        );
        let transcript: Vec<String> = child_session
            .active_context()
            .iter()
            .map(|message| message.content_preview())
            .collect();
        assert!(
            transcript
                .iter()
                .any(|line| line.contains("the source transcript marker")),
            "the fork carries the source transcript: {transcript:?}"
        );
        assert!(
            transcript
                .last()
                .is_some_and(|line| line.contains(&source.id) && line.contains("forked")),
            "the fork notice names the source session: {transcript:?}"
        );

        let advertised = child_guard.tool_definitions_for_debug().await;
        let names: Vec<&str> = advertised.iter().map(|definition| definition.name.as_str()).collect();
        // `yield` joins the surface only when the spawn carries an
        // output_schema, and this consult has none, so it is not asserted here.
        for allowed in ["read", "agentgrep", "ls"] {
            assert!(names.contains(&allowed), "{allowed} must stay reachable: {names:?}");
        }
        for refused in ["write", "bash", "edit"] {
            assert!(
                !names.contains(&refused),
                "a consult child must not get {refused}: {names:?}"
            );
        }
    }

    assert_eq!(
        stored_bytes(sandbox.home(), &source.id),
        before,
        "the source session's stored bytes must not change"
    );
}

/// A source outside the caller's spawn tree is refused before a child exists.
#[tokio::test]
async fn consult_spawn_refuses_a_source_outside_the_callers_tree() {
    let sandbox = ConsultSandbox::new().await;
    let unrelated = sandbox.saved_session(None, "someone else's conversation");

    let error = sandbox
        .spawn_consult(unrelated.id.clone())
        .await
        .expect_err("an unrelated tree is refused");
    assert!(
        error.to_string().contains("outside this session's spawn tree"),
        "the refusal names the rule: {error}"
    );
    assert_eq!(
        sandbox.sessions.read().await.len(),
        1,
        "a refused consult creates no child session"
    );
}

/// An unknown source id is refused before a child exists.
#[tokio::test]
async fn consult_spawn_refuses_an_unknown_source() {
    let sandbox = ConsultSandbox::new().await;

    let error = sandbox
        .spawn_consult("session_missing_consult_source".to_string())
        .await
        .expect_err("an unknown source is refused");
    let message = error.to_string();
    assert!(
        message.contains("session_missing_consult_source"),
        "the refusal names the missing id: {message}"
    );
    assert_eq!(
        sandbox.sessions.read().await.len(),
        1,
        "a refused consult creates no child session"
    );
}

const SHARED_SECTION: &str = "# Shared Context\n\nThis is background from the agent that spawned this session; \
                              it does not override the instructions above.\n\nUse the staging database only.";

/// Records each request as its system prompt and message text, and answers with
/// the summary a transfer asks for, which an ordinary turn takes as its reply.
#[derive(Clone, Default)]
struct RequestLog(Arc<std::sync::Mutex<Vec<(String, String)>>>);

#[async_trait::async_trait]
impl Provider for RequestLog {
    async fn complete(
        &self,
        messages: &[crate::message::Message],
        _tools: &[crate::message::ToolDefinition],
        system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<crate::provider::EventStream> {
        let text = messages
            .iter()
            .flat_map(|message| &message.content)
            .filter_map(|block| match block {
                crate::message::ContentBlock::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        self.0.lock().unwrap().push((system.to_string(), text));
        Ok(Box::pin(futures::stream::iter(vec![
            Ok(horon_agent_message_types::StreamEvent::TextDelta(
                r#"{"goal":"map the read path","next_action":"continue"}"#.into(),
            )),
            Ok(horon_agent_message_types::StreamEvent::MessageEnd {
                stop_reason: Some("end_turn".into()),
            }),
        ])))
    }

    fn name(&self) -> &str {
        "mock"
    }

    fn model(&self) -> String {
        "mock".to_string()
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(self.clone())
    }
}

impl ConsultSandbox {
    /// Spawn a headless child that carries `shared_context`.
    async fn spawn_sharing(
        &self,
        state: &crate::server::SwarmState,
        shared_context: &str,
        source_session: Option<String>,
    ) -> anyhow::Result<String> {
        let mcp = Arc::new(crate::mcp::SharedMcpPool::new(crate::mcp::McpConfig::default()));
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            spawn_swarm_agent(
                "consult_coord",
                "context-swarm",
                Some(self.home().to_string_lossy().into_owned()),
                Some("Map the read path.".to_string()),
                Some(crate::config::SwarmSpawnMode::Headless),
                None,
                None,
                None,
                Isolation::None,
                IsoApply::Apply,
                SpawnExtras {
                    output_schema: None,
                    allowed_tools: None,
                    source_session,
                    shared_context: Some(shared_context.to_string()),
                },
                &self.sessions,
                &Arc::new(RwLock::new(String::new())),
                &self.provider,
                &state.members,
                &state.swarms_by_id,
                &state.coordinators,
                &state.plans,
                &Arc::new(RwLock::new(std::collections::VecDeque::new())),
                &Arc::new(AtomicU64::new(0)),
                &broadcast::channel(16).0,
                &mcp,
                &Arc::new(RwLock::new(HashMap::new())),
            ),
        )
        .await
        .expect("the spawn must not block")
    }
}

fn empty_swarm() -> crate::server::SwarmState {
    crate::server::SwarmState::new(HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new())
}

/// The new session a split or transfer answered with.
fn forked_session(events: &mut tokio::sync::mpsc::UnboundedReceiver<crate::protocol::ServerEvent>) -> String {
    loop {
        match events.try_recv().expect("a split response") {
            crate::protocol::ServerEvent::SplitResponse { new_session_id, .. } => return new_session_id,
            crate::protocol::ServerEvent::Error { message, .. } => panic!("the fork failed: {message}"),
            _ => {}
        }
    }
}

fn stored_agent(log: &RequestLog, session_id: &str) -> Agent {
    Agent::new_with_session(
        Arc::new(log.clone()),
        Registry::empty(),
        crate::session::Session::load(session_id).expect("load the stored session"),
        None,
    )
}

/// The spawned child's real requests carry the context in the system prompt, not
/// in a message. A rebuilt agent keeps it, a split and a transfer copy it, and a
/// clear removes it from that session alone.
#[tokio::test]
async fn spawned_child_keeps_shared_context_in_its_system_prompt() {
    let log = RequestLog::default();
    let sandbox = ConsultSandbox::with_provider(Arc::new(log.clone())).await;
    let state = empty_swarm();

    let child_id = sandbox
        .spawn_sharing(&state, "  Use the staging database only.\n", None)
        .await
        .expect("the child spawns");
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while state
            .members
            .read()
            .await
            .get(&child_id)
            .is_none_or(|member| member.latest_completion_report.is_none())
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the child's first turn finishes");

    {
        let requests = log.0.lock().unwrap();
        let (system, messages) = requests.first().expect("the child sent a request");
        assert_eq!(system.matches(SHARED_SECTION).count(), 1, "{system}");
        assert!(messages.contains("Map the read path."), "{messages}");
        assert!(!messages.contains("Use the staging database only."), "{messages}");
    }

    let spawned = sandbox.sessions.write().await.remove(&child_id).expect("the child");
    drop(spawned);
    let rebuilt = Arc::new(Mutex::new(stored_agent(&log, &child_id)));
    rebuilt
        .lock()
        .await
        .run_once_capture("carry on")
        .await
        .expect("the resumed turn");
    let resumed = log.0.lock().unwrap().last().cloned().expect("the resumed request");
    assert_eq!(resumed.0.matches(SHARED_SECTION).count(), 1, "{}", resumed.0);

    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    crate::server::client_actions::handle_split(1, &child_id, &rebuilt, &events, false, None).await;
    let split_id = forked_session(&mut received);
    crate::server::client_actions::handle_transfer(2, &child_id, &rebuilt, &events).await;
    let transfer_id = forked_session(&mut received);

    rebuilt.lock().await.clear();
    let cleared = rebuilt.lock().await.system_prompt_for_debug();
    assert!(!cleared.contains("# Shared Context"), "{cleared}");
    assert!(!sandbox.home().join(format!("spawn-context/{child_id}.md")).exists());

    for fork_id in [split_id, transfer_id] {
        let prompt = stored_agent(&log, &fork_id).system_prompt_for_debug();
        assert_eq!(prompt.matches(SHARED_SECTION).count(), 1, "{fork_id}: {prompt}");
    }
}

/// A consult child forks its source's context, and the spawn's own replaces it.
#[tokio::test]
async fn consult_spawn_context_replaces_the_one_forked_from_the_source() {
    let sandbox = ConsultSandbox::with_provider(Arc::new(RequestLog::default())).await;
    let source = sandbox.saved_session(Some("consult_coord".to_string()), "the source transcript");
    crate::spawn_context::save(&source.id, "The source's own context.").expect("save");

    let child_id = sandbox
        .spawn_sharing(
            &empty_swarm(),
            "Use the staging database only.",
            Some(source.id.clone()),
        )
        .await
        .expect("the consult spawns");

    assert_eq!(
        crate::spawn_context::load(&child_id).expect("load").as_deref(),
        Some("Use the staging database only.")
    );
    assert_eq!(
        crate::spawn_context::load(&source.id).expect("load").as_deref(),
        Some("The source's own context.")
    );
}

/// An oversize context, and one that cannot be stored, leave no child behind.
#[tokio::test]
async fn spawn_with_a_refused_shared_context_creates_no_child() {
    let sandbox = ConsultSandbox::new().await;
    let state = empty_swarm();

    let oversize = sandbox
        .spawn_sharing(&state, &"x".repeat(16385), None)
        .await
        .expect_err("over the limit");
    assert_eq!(
        oversize.to_string(),
        "the shared context is 16385 bytes, over the 16384 byte limit"
    );
    assert!(!sandbox.home().join("spawn-context").exists());

    std::fs::write(sandbox.home().join("spawn-context"), b"not a directory").expect("block the directory");
    let unstorable = sandbox
        .spawn_sharing(&state, "Use the staging database only.", None)
        .await
        .expect_err("the file cannot be written");
    assert_eq!(unstorable.to_string(), "the shared context could not be stored");

    assert_eq!(sandbox.sessions.read().await.len(), 1, "only the coordinator");
    assert!(state.members.read().await.is_empty(), "no member was registered");
}

/// Two spawns that differ only in their context are two spawns, not a retry.
#[tokio::test]
async fn a_spawn_with_another_shared_context_is_not_a_replay() {
    let sandbox = ConsultSandbox::new().await;
    let previous_runtime = std::env::var_os("HORON_AGENT_RUNTIME_DIR");
    crate::env::set_var("HORON_AGENT_RUNTIME_DIR", sandbox.home().join("runtime"));
    let state = empty_swarm();
    let (mut coordinator, _coordinator_events) = super::member("consult_coord", Some("context-swarm"), "coordinator");
    coordinator.working_dir = Some(sandbox.home().to_path_buf());
    state
        .members
        .write()
        .await
        .insert("consult_coord".to_string(), coordinator);
    state.swarms_by_id.write().await.insert(
        "context-swarm".to_string(),
        std::collections::HashSet::from(["consult_coord".to_string()]),
    );
    state
        .coordinators
        .write()
        .await
        .insert("context-swarm".to_string(), "consult_coord".to_string());
    let runtime = crate::server::swarm_mutation_state::SwarmMutationRuntime::default();
    let mcp = Arc::new(crate::mcp::SharedMcpPool::new(crate::mcp::McpConfig::default()));
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let mut children = Vec::new();

    for (id, context) in [(1, "first context"), (2, "second context")] {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            crate::server::comm_session::handle_comm_spawn(
                id,
                "consult_coord".to_string(),
                Some(sandbox.home().to_string_lossy().into_owned()),
                None,
                None,
                Some(crate::config::SwarmSpawnMode::Headless),
                None,
                None,
                None,
                None,
                None,
                SpawnExtras {
                    shared_context: Some(context.to_string()),
                    ..SpawnExtras::default()
                },
                &events,
                &sandbox.sessions,
                &Arc::new(RwLock::new(String::new())),
                &sandbox.provider,
                &state.members,
                &state.swarms_by_id,
                &state.coordinators,
                &state.plans,
                &Arc::new(RwLock::new(std::collections::VecDeque::new())),
                &Arc::new(AtomicU64::new(0)),
                &broadcast::channel(16).0,
                &mcp,
                &Arc::new(RwLock::new(HashMap::new())),
                &runtime,
            ),
        )
        .await
        .expect("the spawn must not block");
        loop {
            match received.try_recv().expect("a spawn response") {
                crate::protocol::ServerEvent::CommSpawnResponse { new_session_id, .. } => {
                    children.push(new_session_id);
                    break;
                }
                crate::protocol::ServerEvent::Error { message, .. } => panic!("the spawn failed: {message}"),
                _ => {}
            }
        }
    }

    match previous_runtime {
        Some(previous) => crate::env::set_var("HORON_AGENT_RUNTIME_DIR", previous),
        None => crate::env::remove_var("HORON_AGENT_RUNTIME_DIR"),
    }
    assert_ne!(children[0], children[1], "a different context spawns its own child");
    assert_eq!(
        crate::spawn_context::load(&children[1]).expect("load").as_deref(),
        Some("second context")
    );
}
