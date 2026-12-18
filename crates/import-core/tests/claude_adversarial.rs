//! Adversarial / edge-case tests for the Claude Code JSONL parser and the
//! parent_uuid ordering logic in `horon-agent-import-core`.
//!
//! These assert the *target* (correct) behavior agreed with the swarm
//! coordinator:
//!   * A malformed shape inside a single block must NEVER drop the whole line.
//!   * `tool_result.content` may be a string, `null`, or an array of blocks.
//!   * Array `image` blocks flatten to a compact `[image]` placeholder, NOT
//!     their base64 payload (no transcript / context bloat).
//!   * `ordered_claude_code_message_entries` must terminate on cycles and never
//!     drop or duplicate messages; sidechain entries are excluded.
//!
//! Pure functions only (no filesystem / env), so safe to run in parallel.
//! Authored by swarm Worker C (dolphin).

use horon_agent_import_core::{ClaudeCodeEntry, ordered_claude_code_message_entries};

fn parse(line: &str) -> Result<ClaudeCodeEntry, serde_json::Error> {
    serde_json::from_str::<ClaudeCodeEntry>(line)
}

/// A single JSONL line must always deserialize, regardless of block shape.
fn parse_ok(line: &str) -> ClaudeCodeEntry {
    parse(line).unwrap_or_else(|e| panic!("line should never be dropped, but failed to parse: {e}\nline: {line}"))
}

fn ordered_uuids(entries: &[ClaudeCodeEntry]) -> Vec<Option<&str>> {
    ordered_claude_code_message_entries(entries)
        .iter()
        .map(|e| e.uuid.as_deref())
        .collect()
}

// ---------------------------------------------------------------------------
// Edge case 1: newer tool_result.content schema variants
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Large base64 image: explicit memory-bloat guard (edge case 9)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Edge case 2: thinking / redacted_thinking / unknown blocks
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Edge case 3: message.content shapes and unusual roles
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Edge case 4: sidechain entries excluded from ordering
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Edge case 5: parent_uuid chains - branching, cycles, multi-root, self-parent
// ---------------------------------------------------------------------------

#[test]
fn parent_chain_cycle_does_not_infinite_loop_and_keeps_all() {
    // a -> b -> a (mutual parent cycle). The visited-set must terminate and
    // every message must appear exactly once.
    let entries = vec![
        parse_ok(r#"{"type":"user","uuid":"a","parentUuid":"b","message":{"role":"user","content":"A"}}"#),
        parse_ok(r#"{"type":"assistant","uuid":"b","parentUuid":"a","message":{"role":"assistant","content":"B"}}"#),
    ];
    let ordered = ordered_uuids(&entries);
    assert_eq!(ordered.len(), 2, "cycle must not drop or duplicate: {ordered:?}");
    assert!(ordered.contains(&Some("a")));
    assert!(ordered.contains(&Some("b")));
}
