//! The request projection: what the provider receives versus what the session
//! stores, and the cost of a projection with no `pre_request` hook configured.

use super::*;
use crate::hooks::pre_request::RequestContext;
use crate::message::{Message, Role};
use horon_agent_message_types::ContentBlock;
/// Environment overrides for one test, restored on drop.
struct HookEnv {
    previous: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl HookEnv {
    fn install(values: &[(&'static str, Option<String>)]) -> Self {
        let previous = values
            .iter()
            .map(|(key, _)| (*key, std::env::var_os(key)))
            .collect::<Vec<_>>();
        for (key, value) in values {
            match value {
                Some(value) => crate::env::set_var(key, value),
                None => crate::env::remove_var(key),
            }
        }
        crate::config::invalidate_config_cache();
        Self { previous }
    }
}

impl Drop for HookEnv {
    fn drop(&mut self) {
        for (key, value) in self.previous.drain(..) {
            match value {
                Some(value) => crate::env::set_var(key, value),
                None => crate::env::remove_var(key),
            }
        }
        crate::config::invalidate_config_cache();
    }
}

fn user_message(text: &str) -> Message {
    Message {
        role: Role::User,
        content: vec![ContentBlock::Text {
            text: text.to_string(),
            cache_control: None,
        }],
        timestamp: None,
        tool_duration_ms: None,
    }
}

fn context<'a>(system: &'a str) -> RequestContext<'a> {
    RequestContext {
        session_id: "ses_projection",
        cwd: None,
        turn: 1,
        model: "projection-model",
        system,
    }
}

#[tokio::test]
async fn structural_unset_pre_request_is_free() {
    let _guard = crate::storage::lock_test_env();
    let _counters = crate::perf::lock_perf_counters().await;
    let _env = HookEnv::install(&[
        ("HORON_AGENT_HOOK_PRE_REQUEST", None),
        ("HORON_AGENT_HOOK_PRE_REQUEST_TIMEOUT_MS", None),
    ]);

    let messages = (0..8)
        .map(|index| user_message(&format!("message {index}")))
        .collect::<Vec<_>>();
    horon_agent_perf_counters::reset();
    let copies_before = super::request_extra_clone_counters();
    let projected = project(&context("SYSTEM"), &messages)
        .await
        .expect("the projection does not fail");
    let copies_after = super::request_extra_clone_counters();
    let spawns = horon_agent_perf_counters::snapshot().hook_process_spawns;

    assert!(
        projected.is_none(),
        "an unset hook leaves the request borrowing its own messages"
    );
    assert_eq!(spawns, 0, "an unset pre_request hook spawns no process");
    assert_eq!(
        copies_after.0 - copies_before.0,
        0,
        "an unset pre_request hook copies no message"
    );
    std::println!(
        "STRUCTURAL_PERF section=hooks source=request-messages request_messages_in_probe={} hook_process_spawns={} request_message_copies={}",
        messages.len(),
        spawns,
        copies_after.0 - copies_before.0
    );
}
