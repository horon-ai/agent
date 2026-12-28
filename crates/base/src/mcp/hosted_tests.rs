//! The hosted decision matrix, and the two process choke points it guards.
//!
//! The matrix drives [`decide`] with explicit policies, so no test depends on the
//! process environment. The two choke points start real children, which ends the
//! process's hosting policy once, so each runs in a child of this test binary
//! (`--exact --ignored`): that child owns its environment and its logger.

use super::*;
use crate::hosting::{HostingMode, HostingPolicy, HostingSection, TenantId};

fn tenant() -> TenantId {
    TenantId::parse("acme").expect("valid tenant id")
}

fn hosting(mode: HostingMode, section: HostingSection) -> HostingPolicy {
    let tenant_id = mode.is_hosted().then(tenant);
    HostingPolicy::new(mode, tenant_id, &section).expect("policy")
}

fn shared_worker() -> HostingPolicy {
    hosting(HostingMode::SharedWorker, HostingSection::default())
}

/// One request per row of the matrix.
fn operations() -> Vec<HostedRequest<'static>> {
    vec![
        HostedRequest::server(HostedOperation::Stdio, "editor"),
        HostedRequest::server(HostedOperation::SessionStdio, "editor"),
        HostedRequest::server(HostedOperation::PooledStdio, "editor"),
        HostedRequest::server(HostedOperation::Remote, "web"),
        HostedRequest::package("weather"),
    ]
}

fn reason(policy: &HostingPolicy, request: &HostedRequest<'_>) -> RefusalReason {
    decide(policy, request)
        .expect_err("the policy refuses this operation")
        .reason()
}

#[test]
fn a_shared_worker_refuses_every_operation() {
    for request in operations() {
        assert_eq!(
            reason(&shared_worker(), &request),
            RefusalReason::SharedWorker,
            "{}",
            request.operation.as_str()
        );
    }
}

#[test]
fn cached_server_config_gate_respects_allowed_mcp_servers_and_shared_worker() {
    let stdio_cfg: super::super::protocol::McpServerConfig =
        serde_json::from_value(serde_json::json!({"command": "python3"})).expect("stdio config");
    let remote_cfg: super::super::protocol::McpServerConfig =
        serde_json::from_value(serde_json::json!({"url": "http://127.0.0.1:9999/mcp"})).expect("remote config");

    let container = hosting(
        HostingMode::PerUserContainer,
        HostingSection {
            allowed_mcp_servers: Some(vec!["한글서버".to_string()]),
            ..Default::default()
        },
    );
    assert!(policy_permits_server_config(&container, "한글서버", &stdio_cfg));
    assert!(!policy_permits_server_config(&container, "http-srv", &remote_cfg));

    let shared = shared_worker();
    assert!(!policy_permits_server_config(&shared, "한글서버", &stdio_cfg));
    assert!(!policy_permits_server_config(&shared, "http-srv", &remote_cfg));

    let unhosted = hosting(
        HostingMode::None,
        HostingSection {
            allowed_mcp_servers: Some(vec![]),
            ..Default::default()
        },
    );
    assert!(policy_permits_server_config(&unhosted, "http-srv", &remote_cfg));
}

// ---------------------------------------------------------------------------
// Real children, one fresh process per hosting mode
// ---------------------------------------------------------------------------
