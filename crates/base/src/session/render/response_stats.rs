//! Aggregate persisted provider calls, not rendered rows (tool-only calls may
//! render no assistant row). Work over the full record even for a compacted view.
use super::{ContentBlock, RenderedMessage, Role};
use horon_agent_session_types::{ResponseStats, StoredMessage};

fn is_user_prompt(message: &StoredMessage) -> bool {
    matches!(message.role, Role::User)
        && message.display_role.is_none()
        && !super::is_internal_system_reminder(message)
        && !super::is_auto_poke_user_message(message)
        && !super::super::is_scheduled_task_message(message)
        && message.content.iter().any(|block| match block {
            ContentBlock::Text { text, .. } => {
                !text.trim().is_empty() && super::parse_attached_image_label(text).is_none()
            }
            ContentBlock::Image { .. } | ContentBlock::Audio { .. } => true,
            _ => false,
        })
        // Tool-result rows can include synthetic text and images. They are a
        // continuation of the same turn, not another human prompt.
        && !message.content.iter().any(|block| matches!(block, ContentBlock::ToolResult { .. }))
}

pub(super) fn attach(messages: &[StoredMessage], rendered: &mut [RenderedMessage]) {
    let row_by_stored_index: std::collections::HashMap<_, _> = rendered
        .iter()
        .enumerate()
        .filter(|(_, row)| row.role == "assistant")
        .filter_map(|(i, row)| row.stored_index.map(|stored| (stored, i)))
        .collect();
    let mut start = 0;
    for end in 0..=messages.len() {
        if end == messages.len() || is_user_prompt(&messages[end]) {
            attach_turn(messages, start, end, rendered, &row_by_stored_index);
            start = end;
        }
    }
}

fn attach_turn(
    messages: &[StoredMessage],
    start: usize,
    end: usize,
    rendered: &mut [RenderedMessage],
    row_by_stored_index: &std::collections::HashMap<usize, usize>,
) {
    let assistants: Vec<_> = (start..end)
        .filter(|&i| matches!(messages[i].role, Role::Assistant))
        .collect();
    let Some(&last) = assistants.last() else {
        return;
    };
    // A pending tool call is not a completed response. Do not attach its usage
    // to an earlier visible assistant row, even when the pending call is hidden.
    if messages[last]
        .content
        .iter()
        .any(|block| matches!(block, ContentBlock::ToolUse { .. }))
    {
        return;
    }
    let Some(&row_index) = row_by_stored_index.get(&last) else {
        return;
    };
    let row = &mut rendered[row_index];
    let sum = |field: fn(&horon_agent_session_types::StoredTokenUsage) -> Option<u64>| {
        assistants.iter().try_fold(0u64, |total, &i| {
            total.checked_add(field(messages[i].token_usage.as_ref()?)?)
        })
    };
    let stats = ResponseStats {
        duration_secs: None,
        input_tokens: sum(|usage| Some(usage.input_tokens)),
        output_tokens: sum(|usage| Some(usage.output_tokens)),
        cache_read_tokens: sum(|usage| usage.cache_read_input_tokens),
        cache_creation_tokens: sum(|usage| usage.cache_creation_input_tokens),
    };
    if stats.input_tokens.is_some()
        || stats.output_tokens.is_some()
        || stats.cache_read_tokens.is_some()
        || stats.cache_creation_tokens.is_some()
    {
        row.response_stats = Some(stats);
    }
}
