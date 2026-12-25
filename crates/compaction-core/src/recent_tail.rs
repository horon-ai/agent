//! Which messages stay word for word after a compaction.

use crate::{
    COMPACTION_RECOVERY_BAND, is_user_intent, message_has_tool_result, message_token_count, reserve_floor_tokens,
};
use horon_agent_message_types::Message;

/// Most tokens the kept messages may hold so that the context lands inside the
/// recovery band.
///
/// The band is 80% of the trigger; the tail gets what the band leaves above
/// the reserve floor, or half the band when the floor alone fills it.
pub fn tail_budget_tokens(window: usize, threshold_tokens: usize, configured_reserve: Option<usize>) -> usize {
    let band = (threshold_tokens as f64 * COMPACTION_RECOVERY_BAND) as usize;
    let reserve_floor = reserve_floor_tokens(configured_reserve, window);
    let tail_budget = if band > reserve_floor {
        band - reserve_floor
    } else {
        band / 2
    };
    tail_budget.max(1)
}

/// Index of the first message kept verbatim when the recent tail is limited to
/// `recent_tokens` tokens.
///
/// Messages are measured in tokens ([`message_token_count`]), so a Korean
/// message is no longer priced by its UTF-8 byte length. At least `min_turns`
/// messages are always kept. The running turn, from the newest user message on,
/// stays whole while it holds at most `turn_tokens`. A longer one is cut like
/// older history, because a turn of many tool rounds would otherwise fill the
/// window with nothing left to compact; the caller then carries the user's
/// message in the summary. Tool call/result pairing is enforced by the caller
/// with [`safe_compaction_cutoff`](crate::safe_compaction_cutoff).
pub fn recent_cutoff_for_token_budget(
    messages: &[Message],
    recent_tokens: usize,
    min_turns: usize,
    turn_tokens: usize,
) -> usize {
    let mut retained = 0usize;
    let mut cutoff = None;
    let floor = messages.len().saturating_sub(min_turns);
    for (index, message) in messages.iter().enumerate().rev() {
        retained = retained.saturating_add(message_token_count(message));
        if message_has_tool_result(message) {
            continue;
        }
        if retained > recent_tokens && cutoff.is_some_and(|start| start <= floor) {
            break;
        }
        cutoff = Some(index);
    }
    let cutoff = cutoff.unwrap_or(0);
    let Some(request) = messages.iter().rposition(is_user_intent) else {
        return cutoff;
    };
    if cutoff <= request {
        return cutoff;
    }
    let turn: usize = messages[request..].iter().map(message_token_count).sum();
    if turn <= turn_tokens { request } else { cutoff }
}
