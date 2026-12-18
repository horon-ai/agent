//! Deterministic decision for whether an attached goal continues the run.
//!
//! Pure over the goal status, the shutdown signal, pending user input, and the
//! number of continuations already spent. The caller reads the goal, observes
//! the signals, and performs the continuation.

/// Maximum consecutive automatic continuations one goal run may spend.
pub const GOAL_CONTINUATION_CAP: u8 = 8;

/// Synthetic user message injected to continue work on an active goal.
pub const GOAL_CONTINUATION_MESSAGE: &str = "[auto] The goal is still active. Continue the work from where you left off, keep the goal and the todo list up to date, and do not reply conversationally or wait for the user.";

/// Synthetic user message injected for the last turn before a goal stops.
///
/// The goal is about to reach its token budget, so the turn must not start new
/// work: it records what exists and leaves the store in a state an operator can
/// pick up from. Written as an instruction rather than a question because the
/// daemon is headless and nobody is there to answer.
pub const GOAL_BUDGET_WRAP_UP_MESSAGE: &str = "[auto] The goal is about to reach its token budget. Stop starting new work. Finish or safely abandon the step you are on, record what you completed and what remains in the goal and todo list, and then reply with a short summary. Do not begin another tool-heavy task.";

/// What the decision depends on, as observed by the caller.
///
/// There is deliberately no "last message was user input" field: at turn end
/// the session tail is always an assistant message, so such a value can never
/// be true. Pending user input arrives through [`pending_user_interrupt`](Self::pending_user_interrupt).
pub struct GoalContinuationInput<'a> {
    /// Attached goal status, or `None` when the session has no goal.
    pub goal_status: Option<&'a str>,
    /// A graceful shutdown was requested.
    pub is_graceful_shutdown: bool,
    /// User input is waiting to be handled by the next turn.
    pub pending_user_interrupt: bool,
    /// Continuations already spent for this goal run.
    pub consecutive_continuations: u8,
    /// Tokens the session has spent so far, as the provider reported them.
    pub tokens_spent: u64,
    /// The goal's token ceiling, or `None` when it has none.
    pub budget_tokens: Option<u64>,
}

/// What the caller should do after a turn ends with an attached goal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalContinuation {
    /// Inject [`GOAL_CONTINUATION_MESSAGE`] and run another turn.
    Continue,
    /// Inject [`GOAL_BUDGET_WRAP_UP_MESSAGE`] for one last turn, then move the
    /// goal to a non-active status. Spent already reached the budget, so this
    /// is the only turn the run may still take.
    WrapUp,
    /// End the run; the payload names the condition that decided it.
    Stop(&'static str),
}

/// Decide whether an attached goal continues the run.
///
/// First match wins: graceful shutdown, no goal, a status other than `active`,
/// pending user input, an exhausted budget, the continuation cap, then
/// continue.
///
/// The budget is checked before the cap on purpose: a goal that has spent its
/// allowance stops because of the money, and reporting `cap` would name the
/// wrong cause. The wrap-up fires exactly at the budget, not after it, so the
/// run gets one bounded turn to leave a usable state behind.
pub fn decide_goal_continuation(input: &GoalContinuationInput<'_>) -> GoalContinuation {
    if input.is_graceful_shutdown {
        return GoalContinuation::Stop("shutting-down");
    }
    let Some(status) = input.goal_status else {
        return GoalContinuation::Stop("no-goal");
    };
    if status != "active" {
        return GoalContinuation::Stop("goal-not-active");
    }
    if input.pending_user_interrupt {
        return GoalContinuation::Stop("user-input");
    }
    if let Some(budget) = input.budget_tokens {
        // A zero budget is refused at the write path, so it cannot reach here
        // as a legitimate ceiling; treat it as already spent.
        if input.tokens_spent >= budget {
            return GoalContinuation::WrapUp;
        }
    }
    if input.consecutive_continuations >= GOAL_CONTINUATION_CAP {
        return GoalContinuation::Stop("cap");
    }
    GoalContinuation::Continue
}
