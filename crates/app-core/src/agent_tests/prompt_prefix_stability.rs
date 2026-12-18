//! The cached static prefix across the life of one session.
//!
//! A provider caches the static system prompt as the head of every request, so
//! two things have to hold. Inside a session the prefix never moves and costs
//! no file read to rebuild, whatever the transcript does and whatever is
//! edited on disk meanwhile. At a session boundary (a clear, another working
//! directory, a restored session) the sources are read again, so an edit is
//! never lost, only deferred to the next boundary.

use super::prompt_request_bytes::without_clock;
use super::tool_tiers::{ProfileEnv, agent_with_mcp_management_tool};
use super::*;
use crate::config::CORE_TOOL_PROFILE;

/// The session names `eval`'s tier, so a host with no Python on PATH and a
/// host with one build the same prefix. Its size ceiling is the structural
/// gate's `prompt_static_bytes_max`, not a pin here.
const PIN_CONFIG: &str = "[tools]\nprofile = \"core\"\n\n[tools.load_mode]\neval = \"discoverable\"\n";

/// Tool calls answered before the prefix is compared for the last time.
const TOOL_ROUND_TRIPS: usize = 3;

/// The first prefix is still the prefix after tool calls came back and the
/// transcript was reassembled for the provider, and rebuilding it read no
/// prompt source.
#[tokio::test]
async fn core_static_prefix_is_pinned_across_tool_round_trips() {
    let _guard = crate::storage::lock_test_env();
    let _counters = crate::perf::lock_perf_counters().await;
    let _env = ProfileEnv::new(CORE_TOOL_PROFILE, Some(PIN_CONFIG));
    let mut agent = agent_with_mcp_management_tool().await;
    agent.tool_definitions().await;

    let first = agent.build_system_prompt_split(None).static_part;
    let pinned = without_clock(&first);
    assert!(
        !first.contains("\n\n\n"),
        "a part is followed by two blank lines: {first}"
    );

    let before = horon_agent_perf_counters::snapshot();
    agent.add_message(
        Role::User,
        vec![ContentBlock::Text {
            text: "read the parser".to_string(),
            cache_control: None,
        }],
    );
    for round in 0..TOOL_ROUND_TRIPS {
        let call = format!("call-{round}");
        agent.add_message(
            Role::Assistant,
            vec![ContentBlock::ToolUse {
                id: call.clone(),
                name: "read".to_string(),
                input: serde_json::json!({"file_path": "src/lib.rs"}),
                thought_signature: None,
            }],
        );
        agent.add_message(
            Role::User,
            vec![ContentBlock::ToolResult {
                tool_use_id: call,
                content: "fn main() {}".to_string(),
                is_error: None,
                verdict: None,
            }],
        );
        agent.tool_definitions().await;
        let again = agent.build_system_prompt_split(None).static_part;
        assert_eq!(
            without_clock(&again),
            pinned,
            "tool round trip {round} moved the static prefix"
        );
    }

    // The path every request takes to rebuild its transcript, with the
    // compaction manager's fit check in it.
    let (messages, _) = agent.messages_for_provider();
    assert!(!messages.is_empty(), "the reassembled transcript carries the turns");
    let reassembled = agent.build_system_prompt_split(None).static_part;
    assert_eq!(
        without_clock(&reassembled),
        pinned,
        "reassembling the transcript moved the static prefix"
    );

    let after = horon_agent_perf_counters::snapshot();
    assert!(
        after.enabled,
        "the counters are off, so the read count measures nothing"
    );
    assert_eq!(
        after.prompt_source_reads - before.prompt_source_reads,
        0,
        "a request of a running session went to disk for a prompt source"
    );
}
