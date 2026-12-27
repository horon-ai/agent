//! Unit tests for the round-owned context budget.

use super::*;
use crate::tool::ToolOutput;

const TINY_BUDGET: usize = 400;
const TINY_THRESHOLD: usize = 360;

fn output(chars: usize) -> ToolOutput {
    ToolOutput::new("x".repeat(chars))
}

/// Characters that price at about `tokens` tokens. The estimator covers 4.87
/// ASCII characters per token rather than four, so a size stated in tokens
/// converts back with that rate.
const fn chars_in(tokens: usize) -> usize {
    (tokens * 487).div_ceil(100)
}

/// A budget on `TINY_BUDGET` seeded past the guard's overhead floor, which
/// `estimate_compaction_tokens_from_chars` only adds from half the default
/// budget up, so the seed here is exactly what the test sets.
fn budget_with_seed(seed: usize) -> RoundTokenBudget {
    let mut budget = RoundTokenBudget::with_seed(TINY_BUDGET, seed);
    budget.threshold_tokens = TINY_THRESHOLD;
    budget
}

#[test]
fn first_output_is_admitted_and_the_second_that_crosses_is_refused() {
    let mut budget = budget_with_seed(200);

    let first = budget.admit("read", output(chars_in(100)));
    assert_eq!(budget.current_tokens(), 300, "an admitted output is counted");
    assert!(!first.output.contains("CONTEXT LIMIT REACHED"), "{}", first.output);

    let second = budget.admit("read", output(chars_in(100)));
    assert!(
        second.output.contains("CONTEXT LIMIT REACHED"),
        "200 + 100 + 100 crosses the 360 ceiling and must be refused: {}",
        second.output
    );
    assert!(
        second.output.contains("accept_large_output"),
        "the refusal names the flag that would return what still fits: {}",
        second.output
    );
    assert!(
        !second.output.contains("does not apply here"),
        "room remains, so the exhausted sentence's claim would be false: {}",
        second.output
    );
    assert!(
        second.output.contains("/compact"),
        "the refusal carries the tool layer's remedy: {}",
        second.output
    );
}

#[test]
fn the_counter_survives_a_group_boundary() {
    let mut budget = budget_with_seed(350);

    let first = budget.admit("bash", output(chars_in(10)));
    assert!(!first.output.contains("CONTEXT LIMIT REACHED"), "{}", first.output);
    assert_eq!(
        budget.current_tokens(),
        360,
        "the first group lands exactly on the ceiling"
    );

    let second = budget.admit("bash", output(4));
    assert!(
        second.output.contains("CONTEXT LIMIT REACHED"),
        "the second group starts from the first group's total, not from the seed: {}",
        second.output
    );
}

/// `read` answers a repeated read with "unchanged, still in your context", so a
/// read the round withheld must not be remembered as shown.
#[test]
fn a_withheld_read_is_forgotten() {
    use crate::tool::read_state::{self, ReadRecord};
    let session = "round-budget-withheld-read";
    let path = std::path::PathBuf::from("/round-budget/big.txt");
    let remember = || {
        let record = ReadRecord {
            hash: [0; 32],
            edit_evidence: false,
            ranges: vec![(0, 10)],
            hashline: false,
            total_lines: 10,
            tool_call_id: "call".into(),
            snapshot_id: None,
        };
        read_state::record(session, path.clone(), record);
    };
    let mut budget = budget_with_seed(200);

    remember();
    budget.admit_for(session, "read", output(chars_in(10)));
    assert!(read_state::lookup(session, &path).is_some(), "it arrived whole");

    budget.admit_for(session, "read", output(chars_in(300)));
    assert!(read_state::lookup(session, &path).is_none(), "it was withheld");
}
