//! Tests for external cross-session IRC consent, scopes (`once`+1 reply,
//! `session`, `workspace`, `all`, `deny`), `/irc` lock-free command,
//! `shared-worker` hosting refusal, `ExternalWakeBudget`, and session cleanup.

use super::consent::{self, OPT_ALL, OPT_DENY, OPT_ONCE, OPT_SESSION, OPT_WORKSPACE};
use super::test_support::{Fixture, NeverDeliver, TestEnv, install_bus, member};
use crate::tool::ask_bridge::{self, AskPrompt};
use horon_agent_irc_core::{IrcError, IrcLimits, SendRequest};
use horon_agent_tool_types::AskAnswer;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;

async fn external_fixture(ws_a: Option<&str>, ws_b: Option<&str>) -> Fixture {
    let fixture = Fixture::new();
    let (mut a, _ra) = member("ext-a", Some("session:ext-a"), "running", Some("alpha"), None);
    a.working_dir = ws_a.map(PathBuf::from);
    let (mut b, _rb) = member("ext-b", Some("session:ext-b"), "ready", Some("beta"), None);
    b.working_dir = ws_b.map(PathBuf::from);
    fixture.add(a).await;
    fixture.add(b).await;
    fixture
}

fn send_req(from: &str, to: &str, body: &str) -> SendRequest {
    SendRequest {
        from: Arc::from(from),
        to: to.to_string(),
        body: body.to_string(),
        reply_to: None,
        progress: false,
        wake_relay: false,
        nonce: None,
        hop: 0,
    }
}

fn spawn_auto_answer(
    mut rx: mpsc::UnboundedReceiver<AskPrompt>,
    choice: &'static str,
    auto_resolved: bool,
    counter: Arc<AtomicUsize>,
) {
    tokio::spawn(async move {
        while let Some(prompt) = rx.recv().await {
            counter.fetch_add(1, Ordering::SeqCst);
            let qid = prompt.questions[0]
                .id
                .clone()
                .unwrap_or_else(|| "irc_external_consent".to_string());
            drop(prompt.response_tx.send(vec![AskAnswer {
                question_id: qid,
                question: prompt.questions[0].question.clone(),
                selected: vec![choice.to_string()],
                auto_resolved,
            }]));
        }
    });
}

#[tokio::test]
async fn external_consent_fails_closed_on_timeout_and_auto_resolved_answers() {
    let _env = TestEnv::new("[tools]\nirc = true\n[irc]\nconsent_timeout_secs = 1\n");
    consent::registry().clear_for_tests();
    ask_bridge::clear_all();

    let fixture = external_fixture(None, None).await;
    let bus = install_bus(
        Arc::new(fixture.directory()),
        Arc::new(NeverDeliver),
        IrcLimits::default(),
    );

    // 1. Unattended -> fail-closed immediately.
    let err = bus
        .send(send_req("ext-a", "ext-b", "hello"))
        .await
        .expect_err("unattended external send must fail closed");
    assert!(matches!(err, IrcError::Unauthorized { .. }), "got {err}");

    // 2. Client attached but silent -> times out and fails closed.
    let (tx, mut rx) = mpsc::unbounded_channel::<AskPrompt>();
    let token = ask_bridge::install("ext-a", tx);
    let drain = tokio::spawn(async move {
        let _prompt = rx.recv().await;
        tokio::time::sleep(Duration::from_secs(3)).await;
    });
    let err = bus
        .send(send_req("ext-a", "ext-b", "hello timeout"))
        .await
        .expect_err("timeout must fail closed");
    assert!(
        matches!(&err, IrcError::Unauthorized { reason, .. } if reason.contains("timed out")),
        "expected timeout error, got: {err}"
    );
    drain.abort();
    ask_bridge::clear("ext-a", token);

    // 3. `auto_resolved: true` answer -> rejected fail-closed.
    let (tx, rx) = mpsc::unbounded_channel::<AskPrompt>();
    let token = ask_bridge::install("ext-a", tx);
    let count = Arc::new(AtomicUsize::new(0));
    spawn_auto_answer(rx, OPT_SESSION, true, Arc::clone(&count));
    let err = bus
        .send(send_req("ext-a", "ext-b", "auto-resolved attempt"))
        .await
        .expect_err("auto-resolved answer must be rejected");
    assert!(matches!(err, IrcError::Unauthorized { .. }), "got {err}");
    ask_bridge::clear("ext-a", token);
}

#[tokio::test]
async fn external_consent_scopes_once_session_workspace_all_deny_and_coalesce() {
    let _env = TestEnv::new("[tools]\nirc = true\n");
    consent::registry().clear_for_tests();
    ask_bridge::clear_all();

    let dir = tempfile::tempdir().expect("workspace dir");
    let ws = dir.path().to_string_lossy().into_owned();
    let fixture = external_fixture(Some(&ws), Some(&ws)).await;
    let bus = install_bus(
        Arc::new(fixture.directory()),
        Arc::new(NeverDeliver),
        IrcLimits::default(),
    );

    // Scope 1: `once` allows this send + 1 reply from `ext-b` -> `ext-a`, then re-blocks.
    let (tx, rx) = mpsc::unbounded_channel::<AskPrompt>();
    let token = ask_bridge::install("ext-a", tx);
    let prompts = Arc::new(AtomicUsize::new(0));
    spawn_auto_answer(rx, OPT_ONCE, false, Arc::clone(&prompts));

    bus.send(send_req("ext-a", "ext-b", "question once"))
        .await
        .expect("once allows initial send");
    assert_eq!(prompts.load(Ordering::SeqCst), 1);
    ask_bridge::clear("ext-a", token);

    // One reply back from `ext-b` to `ext-a` succeeds without any prompt via the reply ticket.
    bus.send(send_req("ext-b", "ext-a", "single reply"))
        .await
        .expect("1-shot reply ticket succeeds");
    // Second reply has consumed the ticket and fails closed (no client attached).
    let second_reply = bus
        .send(send_req("ext-b", "ext-a", "second reply"))
        .await
        .expect_err("second reply after once must require fresh consent");
    assert!(matches!(second_reply, IrcError::Unauthorized { .. }));

    // Scope 2: `session` grants symmetric pair + coalesces concurrent prompts into 1.
    let (tx, mut rx) = mpsc::unbounded_channel::<AskPrompt>();
    let token = ask_bridge::install("ext-a", tx);
    let prompts = Arc::new(AtomicUsize::new(0));
    let p_count = Arc::clone(&prompts);
    tokio::spawn(async move {
        if let Some(prompt) = rx.recv().await {
            p_count.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(60)).await;
            drop(prompt.response_tx.send(vec![AskAnswer {
                question_id: "irc_external_consent".to_string(),
                question: prompt.questions[0].question.clone(),
                selected: vec![OPT_SESSION.to_string()],
                auto_resolved: false,
            }]));
        }
    });
    let (r1, r2) = tokio::join!(
        bus.send(send_req("ext-a", "ext-b", "concurrent 1")),
        bus.send(send_req("ext-a", "ext-b", "concurrent 2")),
    );
    assert!(r1.is_ok() && r2.is_ok(), "both coalesced sends succeed");
    assert_eq!(
        prompts.load(Ordering::SeqCst),
        1,
        "concurrent sends coalesce into 1 prompt"
    );
    ask_bridge::clear("ext-a", token);

    // Symmetric: `ext-b` -> `ext-a` now succeeds immediately with no prompt.
    bus.send(send_req("ext-b", "ext-a", "symmetric reply"))
        .await
        .expect("session grant is symmetric");

    // Scope 3: `workspace` allows another external session in the same workspace.
    consent::registry().clear_for_tests();
    let (mut c, _rc) = member("ext-c", Some("session:ext-c"), "ready", Some("gamma"), None);
    c.working_dir = Some(PathBuf::from(&ws));
    fixture.add(c).await;
    let (tx, rx) = mpsc::unbounded_channel::<AskPrompt>();
    let token = ask_bridge::install("ext-a", tx);
    let prompts = Arc::new(AtomicUsize::new(0));
    spawn_auto_answer(rx, OPT_WORKSPACE, false, Arc::clone(&prompts));
    bus.send(send_req("ext-a", "ext-b", "approve workspace"))
        .await
        .expect("workspace option succeeds");
    ask_bridge::clear("ext-a", token);
    bus.send(send_req("ext-a", "ext-c", "same workspace peer"))
        .await
        .expect("third session in same workspace is immediately allowed");

    // Scope 4: `deny` blocks pair until explicitly revoked; `all` grants any external peer.
    consent::registry().clear_for_tests();
    let (tx, rx) = mpsc::unbounded_channel::<AskPrompt>();
    let token = ask_bridge::install("ext-a", tx);
    let prompts = Arc::new(AtomicUsize::new(0));
    spawn_auto_answer(rx, OPT_DENY, false, Arc::clone(&prompts));
    let denied = bus
        .send(send_req("ext-a", "ext-b", "please"))
        .await
        .expect_err("deny option blocks send");
    assert!(matches!(denied, IrcError::Unauthorized { .. }));
    assert_eq!(prompts.load(Ordering::SeqCst), 1);
    // Subsequent attempt is blocked immediately WITHOUT re-prompting.
    let blocked_again = bus
        .send(send_req("ext-a", "ext-b", "retry while blocked"))
        .await
        .expect_err("blocked pair must stay blocked without re-prompting");
    assert!(matches!(blocked_again, IrcError::Unauthorized { .. }));
    assert_eq!(prompts.load(Ordering::SeqCst), 1, "blocked pair must not re-prompt");
    ask_bridge::clear("ext-a", token);

    // Revoke and approve `all`.
    consent::registry().revoke_peer("ext-a", "ext-b");
    let (tx, rx) = mpsc::unbounded_channel::<AskPrompt>();
    let token = ask_bridge::install("ext-a", tx);
    let prompts = Arc::new(AtomicUsize::new(0));
    spawn_auto_answer(rx, OPT_ALL, false, Arc::clone(&prompts));
    bus.send(send_req("ext-a", "ext-c", "approve all"))
        .await
        .expect("all option succeeds");
    ask_bridge::clear("ext-a", token);
    bus.send(send_req("ext-a", "ext-b", "covered by all"))
        .await
        .expect("all grant covers other external peers");
}
