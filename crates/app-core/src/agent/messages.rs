use super::*;

impl Agent {
    pub(crate) fn add_message(&mut self, role: Role, content: Vec<ContentBlock>) -> String {
        let id = self.session.add_message(role, content);
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            if let Some(message) = self.session.active_context().last() {
                manager.notify_message_added_blocks(&message.content);
            } else {
                manager.notify_message_added();
            }
        }
        id
    }

    /// Add what background work brought back to a conversation no turn is running in.
    pub(crate) fn add_background_report(&mut self, text: &str) {
        let content = vec![ContentBlock::Text {
            text: text.to_string(),
            cache_control: None,
        }];
        self.add_message_with_display_role(Role::User, content, Some(StoredDisplayRole::BackgroundTask));
        self.persist_session_best_effort("background report");
    }

    pub(crate) fn add_message_with_display_role(
        &mut self,
        role: Role,
        content: Vec<ContentBlock>,
        display_role: Option<StoredDisplayRole>,
    ) -> String {
        let id = self.session.add_message_with_display_role(role, content, display_role);
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            if let Some(message) = self.session.active_context().last() {
                manager.notify_message_added_blocks(&message.content);
            } else {
                manager.notify_message_added();
            }
        }
        id
    }

    /// [`crate::session::Session::add_turn_start_message`]: the message a
    /// turn starts with.
    pub(crate) fn add_turn_start_message(
        &mut self,
        role: Role,
        content: Vec<ContentBlock>,
        display_role: Option<StoredDisplayRole>,
    ) -> String {
        let id = self.session.add_turn_start_message(role, content, display_role);
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            if let Some(message) = self.session.active_context().last() {
                manager.notify_message_added_blocks(&message.content);
            } else {
                manager.notify_message_added();
            }
        }
        id
    }

    pub(crate) fn add_message_with_duration(
        &mut self,
        role: Role,
        content: Vec<ContentBlock>,
        duration_ms: Option<u64>,
    ) -> String {
        let id = self.session.add_message_with_duration(role, content, duration_ms);
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            if let Some(message) = self.session.active_context().last() {
                manager.notify_message_added_blocks(&message.content);
            } else {
                manager.notify_message_added();
            }
        }
        id
    }

    pub(crate) fn add_message_ext(
        &mut self,
        role: Role,
        content: Vec<ContentBlock>,
        duration_ms: Option<u64>,
        token_usage: Option<crate::session::StoredTokenUsage>,
    ) -> String {
        let id = self.session.add_message_ext(role, content, duration_ms, token_usage);
        let compaction = self.registry.compaction();
        if let Ok(mut manager) = compaction.try_write() {
            if let Some(message) = self.session.active_context().last() {
                manager.notify_message_added_blocks(&message.content);
            } else {
                manager.notify_message_added();
            }
        }
        id
    }
}

impl Agent {
    /// Export the full conversation as a markdown transcript.
    ///
    /// Delegates to [`crate::session_export::export_session_markdown`] so the
    /// CLI, the harness API, and the ambient runner share one renderer.
    pub fn export_conversation_markdown(&self) -> Result<String> {
        crate::session_export::export_session_markdown(&self.session)
    }
}

impl Agent {
    /// Whether the current prompt ends with a tool-result round rather than a
    /// plain user turn.
    ///
    /// Inspects only the trailing `User` messages after the most recent
    /// `Assistant` message, and requires an actual `ToolResult` block: system
    /// reminders such as `# Session Context` and `# Turn context` appear on
    /// ordinary turns too and must not trigger empty-post-tool retries.
    pub(super) fn messages_end_with_tool_result(messages: &[Message]) -> bool {
        messages
            .iter()
            .rev()
            .take_while(|message| matches!(message.role, Role::User))
            .any(|message| {
                message
                    .content
                    .iter()
                    .any(|block| matches!(block, ContentBlock::ToolResult { .. }))
            })
    }
}

#[cfg(test)]
mod messages_tests {
    use super::*;

    fn user_text(text: &str) -> Message {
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

    fn assistant_text(text: &str) -> Message {
        Message {
            role: Role::Assistant,
            content: vec![ContentBlock::Text {
                text: text.to_string(),
                cache_control: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        }
    }

    fn user_tool_result(id: &str) -> Message {
        Message {
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_use_id: id.to_string(),
                content: "ok".to_string(),
                is_error: None,
                verdict: None,
            }],
            timestamp: None,
            tool_duration_ms: None,
        }
    }

    #[test]
    fn messages_end_with_tool_result_ignores_system_reminders_and_older_turns() {
        let plain_turn_with_reminders = vec![
            user_text("<system-reminder>\n# Session Context\n</system-reminder>"),
            user_text("hello"),
            user_text("<system-reminder>\n# Turn context\n</system-reminder>"),
        ];
        assert!(!Agent::messages_end_with_tool_result(&plain_turn_with_reminders));

        let follow_up_after_earlier_tool = vec![
            user_text("read file"),
            assistant_text("reading"),
            user_tool_result("call_1"),
            assistant_text("done"),
            user_text("thanks"),
            user_text("<system-reminder>\n# Turn context\n</system-reminder>"),
        ];
        assert!(!Agent::messages_end_with_tool_result(&follow_up_after_earlier_tool));

        let active_post_tool_turn = vec![
            user_text("read file"),
            assistant_text("reading"),
            user_tool_result("call_1"),
            user_text("<system-reminder>\n# Turn context\n</system-reminder>"),
        ];
        assert!(Agent::messages_end_with_tool_result(&active_post_tool_turn));
    }
}
