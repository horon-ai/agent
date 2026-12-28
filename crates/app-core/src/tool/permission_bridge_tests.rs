#![allow(
    clippy::await_holding_lock,
    reason = "the process-wide test env lock is held for the whole test on purpose"
)]

use super::*;
use crate::config::ApprovalMode;
use crate::tool::{Tool, ToolEffects, ToolExecutionMode, ToolOutput, approval_override};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

const CONN: &str = "conn-acp";

struct CountingTool {
    name: &'static str,
    effects: ToolEffects,
    runs: Arc<AtomicUsize>,
}

#[async_trait]
impl Tool for CountingTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "counts its runs"
    }

    fn parameters_schema(&self) -> Value {
        json!({"type": "object"})
    }

    fn effects(&self) -> ToolEffects {
        self.effects
    }

    async fn execute(&self, _input: Value, _ctx: ToolContext) -> anyhow::Result<ToolOutput> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        Ok(ToolOutput::new("ran"))
    }
}

struct Home {
    previous: Option<std::ffi::OsString>,
    _dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", dir.path());
        crate::config::invalidate_config_cache();
        Self { previous, _dir: dir }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::invalidate_config_cache();
    }
}

struct Fixture {
    session: String,
    registry: Registry,
    shell_runs: Arc<AtomicUsize>,
    rx: mpsc::UnboundedReceiver<ServerEvent>,
    acp_token: u64,
    bridge_token: Option<u64>,
    override_token: Option<u64>,
    turn: Option<acp_session::TurnOwnership>,
}

impl Fixture {
    async fn new(session: &str, with_bridge: bool, mode: Option<ApprovalMode>, turn_owner: Option<&str>) -> Self {
        let registry = Registry::empty();
        let shell_runs = Arc::new(AtomicUsize::new(0));
        registry
            .register(
                "bash".to_string(),
                Arc::new(CountingTool {
                    name: "bash",
                    effects: ToolEffects::write().union(ToolEffects::process()),
                    runs: Arc::clone(&shell_runs),
                }),
            )
            .await;
        registry
            .register(
                "write".to_string(),
                Arc::new(CountingTool {
                    name: "write",
                    effects: ToolEffects::write(),
                    runs: Arc::new(AtomicUsize::new(0)),
                }),
            )
            .await;
        let (tx, rx) = mpsc::unbounded_channel();
        let acp_token = acp_session::install(session, CONN, tx.clone());
        let bridge_token = with_bridge.then(|| install(session, CONN, tx));
        let override_token = mode.map(|mode| approval_override::set(session, CONN, mode));
        let turn = Some(acp_session::claim_turn(session, turn_owner));
        Self {
            session: session.to_string(),
            registry,
            shell_runs,
            rx,
            acp_token,
            bridge_token,
            override_token,
            turn,
        }
    }

    fn ctx(&self, call: &str) -> ToolContext {
        ToolContext {
            session_id: self.session.clone(),
            message_id: "permission-bridge-test".to_string(),
            tool_call_id: call.to_string(),
            working_dir: None,
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: ToolExecutionMode::AgentTurn,
        }
    }

    fn ctx_in(&self, call: &str, dir: &std::path::Path) -> ToolContext {
        ToolContext {
            working_dir: Some(dir.to_path_buf()),
            ..self.ctx(call)
        }
    }

    fn bridge(&self) -> Arc<PermissionBridge> {
        bridge_for_connection(&self.session, CONN).expect("the bridge is installed")
    }

    fn spawn_shell(&self, call: &str, command: &str) -> tokio::task::JoinHandle<anyhow::Result<ToolOutput>> {
        self.spawn_with(call, command, self.ctx(call))
    }

    fn spawn_with(
        &self,
        _call: &str,
        command: &str,
        ctx: ToolContext,
    ) -> tokio::task::JoinHandle<anyhow::Result<ToolOutput>> {
        let registry = self.registry.clone();
        let input = json!({"command": command});
        tokio::spawn(async move { registry.execute("bash", input, ctx).await })
    }

    async fn next_request(&mut self) -> (String, String, String, String) {
        match next_event(&mut self.rx).await {
            ServerEvent::ToolPermissionRequested {
                request_id,
                tool_call_id,
                tool_name,
                title,
                ..
            } => (request_id, tool_call_id, tool_name, title),
            other => panic!("expected a permission request, got {other:?}"),
        }
    }

    fn assert_editor_quiet(&mut self) {
        if let Ok(event) = self.rx.try_recv() {
            panic!("the editor must not be sent anything more, got {event:?}");
        }
    }

    /// Answer with a scoped approval, the way `handle_permission_decision`
    /// does: store the grant from the queued request, then record the decision.
    fn answer_scoped(&self, request_id: &str, scope: crate::approval_grants::GrantScope) {
        let request = crate::safety::pending_request(request_id)
            .expect("the queue is readable")
            .expect("the request is still queued");
        assert!(
            crate::approval_grants::record_answer(&request, scope),
            "a single-path write request must be grantable"
        );
        self.answer(request_id, true);
    }

    /// What `handle_permission_decision` does for the owning connection.
    fn answer(&self, request_id: &str, approved: bool) {
        let bridge = self.bridge();
        assert_eq!(bridge.begin_editor_answer(request_id), EditorAnswer::Pending);
        crate::safety::record_permission_via_file(request_id, approved, "api_client", None)
            .expect("the editor's answer is recorded");
        // The decision-store poll may settle first; either way exactly one wins.
        bridge.finish_editor_answer(request_id, approved, "api_client");
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.turn.take());
        if let Some(token) = self.bridge_token {
            clear(&self.session, token);
        }
        if let Some(token) = self.override_token {
            approval_override::clear(&self.session, token);
        }
        acp_session::clear(&self.session, self.acp_token);
    }
}

async fn next_event(rx: &mut mpsc::UnboundedReceiver<ServerEvent>) -> ServerEvent {
    tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("the editor must be sent an event")
        .expect("the editor channel stays open")
}

async fn finished(task: tokio::task::JoinHandle<anyhow::Result<ToolOutput>>) -> anyhow::Result<ToolOutput> {
    tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .expect("the gated call must finish")
        .expect("the gated call must not panic")
}

fn open_key_holds(request_id: &str) -> bool {
    Registry::open_approval_requests()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .values()
        .any(|id| id == request_id)
}

fn recorded(request_id: &str) -> crate::safety::Decision {
    crate::tool::ambient::shared_safety_system()
        .decision_for(request_id)
        .unwrap_or_else(|| panic!("request {request_id} must have a recorded decision"))
}

#[tokio::test]
async fn gate_blocks_until_bridge_allows_then_runs() {
    let _lock = crate::storage::lock_test_env();
    let _home = Home::new();
    let mut fixture = Fixture::new("pb-allow", true, Some(ApprovalMode::Write), Some(CONN)).await;

    let task = fixture.spawn_shell("call-allow", "ls");
    let (request_id, tool_call_id, tool_name, title) = fixture.next_request().await;
    assert_eq!(tool_call_id, "call-allow");
    assert_eq!(tool_name, "bash");
    assert!(title.starts_with("bash: "), "{title}");
    assert_eq!(
        fixture.shell_runs.load(Ordering::SeqCst),
        0,
        "the call must wait for the answer"
    );
    assert!(open_key_holds(&request_id), "the open request carries this call's key");

    fixture.answer(&request_id, true);
    let output = finished(task).await.expect("an approved call runs");
    assert_eq!(output.output, "ran");
    assert_eq!(
        fixture.shell_runs.load(Ordering::SeqCst),
        1,
        "the body runs exactly once"
    );
    assert_eq!(fixture.bridge().pending_len(), 0);
    assert!(!open_key_holds(&request_id), "an approval releases the key");
    fixture.assert_editor_quiet();
}

#[tokio::test]
async fn gate_bridge_deny_returns_denial_text() {
    let _lock = crate::storage::lock_test_env();
    let _home = Home::new();
    let mut fixture = Fixture::new("pb-deny", true, Some(ApprovalMode::Write), Some(CONN)).await;

    let task = fixture.spawn_shell("call-deny", "ls");
    let (request_id, ..) = fixture.next_request().await;
    fixture.answer(&request_id, false);
    let error = finished(task).await.expect_err("a denied call returns its refusal");
    let message = error.to_string();
    assert!(message.contains("was denied"), "{message}");
    assert!(
        message.contains(&request_id),
        "the refusal names the request: {message}"
    );
    assert!(message.contains("answered no"), "{message}");
    assert_eq!(fixture.shell_runs.load(Ordering::SeqCst), 0, "a denied body never runs");
    assert!(!open_key_holds(&request_id));
    fixture.assert_editor_quiet();
}

#[tokio::test]
async fn gate_without_bridge_keeps_refuse_and_retry() {
    let _lock = crate::storage::lock_test_env();
    let _home = Home::new();
    let mut fixture = Fixture::new("pb-no-bridge", false, Some(ApprovalMode::Write), Some(CONN)).await;

    let first = finished(fixture.spawn_shell("call-1", "ls"))
        .await
        .expect_err("without a bridge the gate refuses at once");
    let first = first.to_string();
    assert!(first.contains("needs approval before it runs"), "{first}");
    assert!(first.contains("is queued"), "{first}");
    let second = finished(fixture.spawn_shell("call-2", "ls"))
        .await
        .expect_err("a retry before any answer is refused again")
        .to_string();
    let request_id = |text: &str| {
        text.split_whitespace()
            .skip_while(|word| *word != "Request")
            .nth(1)
            .map(str::to_string)
    };
    assert_eq!(
        request_id(&first),
        request_id(&second),
        "a retry names the same queued request"
    );
    assert_eq!(fixture.shell_runs.load(Ordering::SeqCst), 0);
    fixture.assert_editor_quiet();
}

#[tokio::test]
async fn permission_bridge_cleared_on_disconnect_denies_waiters() {
    let _lock = crate::storage::lock_test_env();
    let _home = Home::new();
    let mut fixture = Fixture::new("pb-disconnect", true, Some(ApprovalMode::Write), Some(CONN)).await;

    let task = fixture.spawn_shell("call-disconnect", "ls");
    let (request_id, ..) = fixture.next_request().await;
    let bridge = fixture.bridge();
    clear(&fixture.session, fixture.bridge_token.take().expect("installed"));
    let message = finished(task).await.expect_err("a dropped editor denies").to_string();
    assert!(message.contains("lost its editor connection"), "{message}");
    assert_eq!(bridge.pending_len(), 0);
    assert_eq!(recorded(&request_id).decided_via, DISCONNECTED_VIA);
    assert!(for_session(&fixture.session).is_none());
    assert_eq!(fixture.shell_runs.load(Ordering::SeqCst), 0);
}

/// A grant is per folder: a sibling folder still asks.
#[tokio::test]
async fn a_folder_grant_does_not_cover_another_folder() {
    let _lock = crate::storage::lock_test_env();
    let _home = Home::new();
    let mut fixture = Fixture::new("pb-grant-narrow", true, Some(ApprovalMode::Write), Some(CONN)).await;
    let work = tempfile::tempdir().expect("work dir");

    let first = fixture.ctx_in("call-narrow-1", work.path());
    let task = {
        let registry = fixture.registry.clone();
        tokio::spawn(async move {
            registry
                .execute("write", json!({"file_path": "notes/a.txt", "content": "x"}), first)
                .await
        })
    };
    let (request_id, ..) = fixture.next_request().await;
    fixture.answer_scoped(&request_id, crate::approval_grants::GrantScope::Folder);
    finished(task).await.expect("approved");

    let other = fixture.ctx_in("call-narrow-2", work.path());
    let task = {
        let registry = fixture.registry.clone();
        tokio::spawn(async move {
            registry
                .execute("write", json!({"file_path": "other/b.txt", "content": "x"}), other)
                .await
        })
    };
    let (request_id, _, tool_name, _) = fixture.next_request().await;
    assert_eq!(tool_name, "write", "a sibling folder is not covered");
    fixture.answer(&request_id, false);
    finished(task).await.expect_err("refused");
}

/// Registers the real dispatcher beside the fixture's counting tools.
async fn with_toolbox(fixture: &Fixture) -> Registry {
    let registry = fixture.registry.clone();
    registry
        .register(
            crate::config::TOOLBOX_TOOL.to_string(),
            Arc::new(crate::tool::toolbox::ToolboxTool::new(registry.downgrade())) as Arc<dyn Tool>,
        )
        .await;
    registry
}

/// A denial on the target is what the outer call returns, and the target itself
/// never executes.
#[tokio::test]
async fn toolbox_run_denied_leaves_the_target_unrun() {
    let _lock = crate::storage::lock_test_env();
    let _home = Home::new();
    let mut fixture = Fixture::new("pb-toolbox-deny", true, Some(ApprovalMode::Write), Some(CONN)).await;
    let registry = with_toolbox(&fixture).await;

    let ctx = fixture.ctx("call-toolbox-deny");
    let input = json!({"action": "run", "tool": "bash", "args": {"command": "echo hi"}});
    let task = tokio::spawn(async move { registry.execute(crate::config::TOOLBOX_TOOL, input, ctx).await });

    let (request_id, ..) = fixture.next_request().await;
    fixture.answer(&request_id, false);
    let message = finished(task)
        .await
        .expect_err("a denied target fails the call that reached it")
        .to_string();
    assert!(message.contains("was denied"), "{message}");
    assert_eq!(
        fixture.shell_runs.load(Ordering::SeqCst),
        0,
        "a denied target never runs"
    );
    fixture.assert_editor_quiet();
}

#[tokio::test]
async fn second_client_attach_and_detach_keeps_first_clients_approval_bridge() {
    let _lock = crate::storage::lock_test_env();
    let _home = Home::new();
    let mut fixture = Fixture::new("pb-two-clients", true, Some(ApprovalMode::Write), Some(CONN)).await;

    // A second interactive client attaches to the same session.
    let (tx2, _rx2) = mpsc::unbounded_channel();
    let token2 = install_interactive(&fixture.session, "conn-second", tx2);

    // First client's turn must still block for approval and run when another
    // surface records the approval decision.
    let task1 = fixture.spawn_shell("call-two-1", "ls");
    let (request_id1, ..) = fixture.next_request().await;
    crate::safety::record_permission_via_file(&request_id1, true, "api_client", None)
        .expect("sibling surface records approval");
    let output1 = finished(task1).await.expect("first turn runs once approved");
    assert_eq!(output1.output, "ran");
    assert!(matches!(
        next_event(&mut fixture.rx).await,
        ServerEvent::ToolPermissionResolved { ref request_id, approved: true, .. } if request_id == &request_id1
    ));

    // Second client disconnects; first client's bridge must remain installed.
    clear(&fixture.session, token2);
    assert!(
        for_session(&fixture.session).is_some(),
        "detaching the second client must not strip the first client's bridge"
    );

    let task2 = fixture.spawn_shell("call-two-2", "ls");
    let (request_id2, ..) = fixture.next_request().await;
    fixture.answer(&request_id2, true);
    let output2 = finished(task2)
        .await
        .expect("subsequent turn still blocks and runs after second client detaches");
    assert_eq!(output2.output, "ran");
    assert_eq!(fixture.shell_runs.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn non_acp_owner_disconnect_keeps_pending_approval_alive_for_surviving_sibling_and_fails_over_next_call() {
    let _lock = crate::storage::lock_test_env();
    let _home = Home::new();
    std::fs::write(
        std::env::var("HORON_HOME").unwrap() + "/config.toml",
        "[tools]\napproval_mode = \"write\"\n",
    )
    .unwrap();
    crate::config::invalidate_config_cache();

    let session = "pb-non-acp-failover";
    let registry = Registry::empty();
    let shell_runs = Arc::new(AtomicUsize::new(0));
    registry
        .register(
            "bash".to_string(),
            Arc::new(CountingTool {
                name: "bash",
                effects: ToolEffects::write().union(ToolEffects::process()),
                runs: Arc::clone(&shell_runs),
            }),
        )
        .await;

    let (tx_a, _rx_a) = mpsc::unbounded_channel();
    let (tx_b, _rx_b) = mpsc::unbounded_channel();
    let token_a = install_interactive(session, "conn-tui-a", tx_a);
    let token_b = install_interactive(session, "conn-tui-b", tx_b);
    let _turn = acp_session::claim_turn(session, Some("conn-tui-a"));

    let ctx = |call: &str| ToolContext {
        session_id: session.to_string(),
        message_id: "pb-failover".to_string(),
        tool_call_id: call.to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: ToolExecutionMode::AgentTurn,
    };

    let reg1 = registry.clone();
    let task1 = tokio::spawn(async move { reg1.execute("bash", json!({"command": "echo one"}), ctx("c1")).await });

    // Wait for Tool #1 to queue its pending request on Client A's bridge.
    let req1 = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(id) = Registry::open_approval_requests()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .find(|(k, _)| k.contains(session))
                .map(|(_, id)| id.clone())
            {
                return id;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("first call must queue an approval");

    // Client A disconnects while Client B remains attached.
    clear(session, token_a);
    drop(_rx_a);
    tokio::task::yield_now().await;

    assert!(
        !task1.is_finished(),
        "disconnecting non-ACP owner with live sibling must not immediately deny the pending approval"
    );
    assert!(
        awaiting_answer(session),
        "session must still report awaiting_answer while surviving sibling can decide"
    );
    assert!(
        crate::tool::ambient::shared_safety_system()
            .decision_for(&req1)
            .is_none(),
        "no acp_disconnected denial may be recorded while sibling is alive"
    );

    // Surviving sibling B answers req1 through `bridge_for_decision`.
    let decision_bridge = bridge_for_decision(session, "conn-tui-b", &req1)
        .expect("sibling B must resolve detached owner's pending bridge");
    assert_eq!(decision_bridge.begin_editor_answer(&req1), EditorAnswer::Pending);
    crate::safety::record_permission_via_file(&req1, true, "api_client", None).unwrap();
    decision_bridge.finish_editor_answer(&req1, true, "api_client");

    let output1 = finished(task1).await.expect("approved call must execute");
    assert_eq!(output1.output, "ran");
    assert_eq!(shell_runs.load(Ordering::SeqCst), 1);

    // Duplicate answer from sibling B on the same request is rejected as AlreadyDecided.
    let dup_bridge = bridge_for_decision(session, "conn-tui-b", &req1).expect("detached bridge remembers decided");
    assert_eq!(dup_bridge.begin_editor_answer(&req1), EditorAnswer::AlreadyDecided);

    // A second tool call in the SAME detached turn fails over to sibling B's bridge,
    // and disconnecting sibling B (the last interactive client) denies it promptly.
    let reg2 = registry.clone();
    let task2 = tokio::spawn(async move { reg2.execute("bash", json!({"command": "echo two"}), ctx("c2")).await });
    let req2 = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(id) = Registry::open_approval_requests()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .find(|(k, id)| k.contains(session) && id.as_str() != req1)
                .map(|(_, id)| id.clone())
            {
                return id;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("second call must block on surviving sibling's bridge");

    clear(session, token_b);
    let err2 = finished(task2)
        .await
        .expect_err("disconnecting the last live interactive client must deny waiting calls")
        .to_string();
    assert!(err2.contains("lost its editor connection"), "{err2}");
    assert_eq!(recorded(&req2).decided_via, DISCONNECTED_VIA);
    assert_eq!(shell_runs.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn acp_owner_disconnect_still_denies_even_with_non_acp_sibling_attached() {
    let _lock = crate::storage::lock_test_env();
    let _home = Home::new();
    let mut fixture = Fixture::new("pb-acp-strict", true, Some(ApprovalMode::Write), Some(CONN)).await;

    let (tx_tui, _rx_tui) = mpsc::unbounded_channel();
    let tui_token = install_interactive(&fixture.session, "conn-tui-sibling", tx_tui);

    let task = fixture.spawn_shell("call-acp-drop", "ls");
    let (request_id, ..) = fixture.next_request().await;

    clear(&fixture.session, fixture.bridge_token.take().expect("acp bridge"));
    let message = finished(task)
        .await
        .expect_err("ACP editor disconnect must still deny immediately")
        .to_string();
    assert!(message.contains("lost its editor connection"), "{message}");
    assert_eq!(recorded(&request_id).decided_via, DISCONNECTED_VIA);
    assert_eq!(fixture.shell_runs.load(Ordering::SeqCst), 0);

    clear(&fixture.session, tui_token);
}
