//! Opt-in live check against an official Hindsight server.
//!
//! The parent target's default suite runs loopback mock servers; this module is
//! the one place that talks to a real Hindsight deployment. It never runs in CI
//! because it is `#[ignore]`, so it needs no `skipped` entry and does not change
//! the target's `min_passed` count.
//!
//! Run it manually against the isolated instance from
//! `.hyper/execute/memory-parity-repair/hindsight-infra/start-local.sh`:
//!
//! ```text
//! HORON_HINDSIGHT_LIVE_API_URL=http://127.0.0.1:18888 \
//!   cargo test --locked -p horon-agent-base --test memory_mnemopi_hindsight \
//!   -- --ignored --exact live::hindsight_live_official_server_round_trip_and_project_isolation
//! ```
//!
//! The URL must name `127.0.0.1` explicitly: `localhost` and every non-loopback
//! host are rejected so a mistyped environment variable cannot send synthetic
//! data (or a bearer token) to a real deployment.

use super::EnvHomeGuard;
use horon_agent_base::config::{HindsightConfig, HindsightScoping};
use horon_agent_base::memory_backends::{ProjectIdentity, RecallHit, RetainItem, hindsight};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const LIVE_URL_ENV: &str = "HORON_HINDSIGHT_LIVE_API_URL";
const RECALL_DEADLINE: Duration = Duration::from_secs(120);

/// Parse the opt-in address, refusing anything but an explicit loopback HTTP URL.
fn live_api_url() -> String {
    let raw = std::env::var(LIVE_URL_ENV).unwrap_or_default();
    let url = raw.trim().trim_end_matches('/');
    let authority = url
        .strip_prefix("http://")
        .unwrap_or_else(|| panic!("{LIVE_URL_ENV} must be http://127.0.0.1:<port>, got {raw:?}"));
    let (host, port) = authority
        .rsplit_once(':')
        .unwrap_or_else(|| panic!("{LIVE_URL_ENV} must include an explicit port, got {raw:?}"));
    assert_eq!(
        host, "127.0.0.1",
        "{LIVE_URL_ENV} must be loopback 127.0.0.1; refusing to contact {raw:?}"
    );
    assert!(
        port.parse::<u16>().is_ok(),
        "{LIVE_URL_ENV} port must be numeric, got {raw:?}"
    );
    format!("http://{authority}")
}

/// A value that no previous run can share: pid plus nanosecond timestamp.
fn unique_run() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after the epoch")
        .as_nanos();
    format!("{}-{nanos}", std::process::id())
}

/// Poll recall until the peak of the stored content is visible or the deadline passes.
async fn recall_until(
    identity: &ProjectIdentity,
    config: &HindsightConfig,
    query: &str,
    needle: &str,
) -> Vec<RecallHit> {
    let deadline = Instant::now() + RECALL_DEADLINE;
    loop {
        let hits = hindsight::recall(identity, config, query)
            .await
            .expect("live Hindsight recall request");
        if hits.iter().any(|hit| hit.content.contains(needle)) || Instant::now() >= deadline {
            return hits;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

fn joined_contents(hits: &[RecallHit]) -> String {
    hits.iter()
        .map(|hit| hit.content.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
#[ignore = "opt-in: needs HORON_HINDSIGHT_LIVE_API_URL=http://127.0.0.1:<port> and a running official Hindsight server"]
async fn hindsight_live_official_server_round_trip_and_project_isolation() {
    let api_url = live_api_url();
    let _home = EnvHomeGuard::new();

    let run = unique_run();
    let alpha_token = format!("alphatoken{run}");
    let beta_token = format!("betatoken{run}");

    // Two checkouts that share one bank but must never recall each other's facts.
    let projects = tempfile::tempdir().expect("temp project root");
    let alpha_dir = projects.path().join(format!("alpha-{run}"));
    let beta_dir = projects.path().join(format!("beta-{run}"));
    std::fs::create_dir_all(&alpha_dir).expect("alpha project dir");
    std::fs::create_dir_all(&beta_dir).expect("beta project dir");
    let alpha = ProjectIdentity::from_working_dir(Some(alpha_dir.to_str().unwrap()));
    let beta = ProjectIdentity::from_working_dir(Some(beta_dir.to_str().unwrap()));

    let config = HindsightConfig {
        api_url,
        bank_id: Some(format!("horon-live-{run}")),
        scoping: HindsightScoping::PerProjectTagged,
        mental_models_enabled: false,
        request_timeout_ms: 30_000,
        retain_timeout_ms: 60_000,
        recall_timeout_ms: 30_000,
        reflect_timeout_ms: 60_000,
        ..Default::default()
    };

    let alpha_content = format!("Live check {alpha_token}: the alpha project keeps its cache in SQLite.");
    let (alpha_ids, alpha_drain) = hindsight::retain_items(
        &alpha,
        &config,
        &[RetainItem {
            content: alpha_content,
            context: Some("live integration check".to_string()),
            tags: Vec::new(),
            scope: None,
            veracity: None,
        }],
    )
    .await
    .expect("live Hindsight retain (alpha)");
    assert_eq!(alpha_ids.len(), 1, "one outbox event for the alpha fact");
    assert_eq!(
        alpha_drain.sent, 1,
        "the alpha fact must reach the server in this drain: {alpha_drain:?}"
    );

    let beta_content = format!("Live check {beta_token}: the beta project keeps its cache in DuckDB.");
    let (beta_ids, beta_drain) = hindsight::retain_items(
        &beta,
        &config,
        &[RetainItem {
            content: beta_content,
            context: Some("live integration check".to_string()),
            tags: Vec::new(),
            scope: None,
            veracity: None,
        }],
    )
    .await
    .expect("live Hindsight retain (beta)");
    assert_eq!(beta_ids.len(), 1, "one outbox event for the beta fact");
    assert_eq!(
        beta_drain.sent, 1,
        "the beta fact must reach the server in this drain: {beta_drain:?}"
    );

    // Tag-scoped recall: each project sees its own fact and never the other's.
    let alpha_hits = recall_until(&alpha, &config, &format!("{alpha_token} cache storage"), &alpha_token).await;
    let alpha_text = joined_contents(&alpha_hits);
    assert!(
        alpha_text.contains(&alpha_token),
        "alpha recall must surface its own fact within {RECALL_DEADLINE:?}: {alpha_text}"
    );
    assert!(
        !alpha_text.contains(&beta_token),
        "alpha recall must not leak the beta project's fact: {alpha_text}"
    );

    let beta_hits = recall_until(&beta, &config, &format!("{beta_token} cache storage"), &beta_token).await;
    let beta_text = joined_contents(&beta_hits);
    assert!(
        beta_text.contains(&beta_token),
        "beta recall must surface its own fact within {RECALL_DEADLINE:?}: {beta_text}"
    );
    assert!(
        !beta_text.contains(&alpha_token),
        "beta recall must not leak the alpha project's fact: {beta_text}"
    );

    // Reflect goes through the same scoped bank and must return an answer.
    let answer = hindsight::reflect(&alpha, &config, &format!("What storage does {alpha_token} use?"), None)
        .await
        .expect("live Hindsight reflect");
    assert!(
        !answer.trim().is_empty(),
        "reflect must return a non-empty answer, got {answer:?}"
    );
}
