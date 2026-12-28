//! A run whose answer is JSON that matches a schema, not prose.
//!
//! The model hands the answer in through the `yield` tool. Handing it in ends
//! the turn, so no further request is spent on closing words nobody reads. A
//! turn that ends without an answer is asked for one, a bounded number of times.

use super::*;
use crate::tool::yield_result::{self, Contract, YIELD_TOOL, YieldTool};

/// Sent when a turn ends and the answer is still owed.
const ANSWER_OWED: &str = "<system-reminder>\nThe turn ended without a result. Call the `yield` tool now with {\"data\": …} matching its output schema, or with {\"error\": \"…\"} if the task cannot be finished.\n</system-reminder>";

impl Agent {
    /// The schema in `text`.
    ///
    /// # Errors
    /// `text` is not JSON, or no validator can use it as a JSON Schema.
    pub fn parse_output_schema(text: &str) -> Result<serde_json::Value> {
        let schema =
            serde_json::from_str(text).map_err(|error| anyhow::anyhow!("the output schema is not JSON: {error}"))?;
        yield_result::validate_schema(&schema)?;
        Ok(schema)
    }

    /// Make a value that matches `schema` the only successful answer of this run.
    pub async fn require_structured_output(&mut self, schema: &serde_json::Value) {
        self.install_yield(schema, Contract::Strict).await;
    }

    /// Give this session the `yield` tool for `schema`.
    ///
    /// The registry has to be this session's own, or siblings see the tool too.
    pub(crate) async fn install_yield(&mut self, schema: &serde_json::Value, contract: Contract) {
        yield_result::prepare(&self.session.id, schema.clone(), contract);
        self.registry
            .register(YIELD_TOOL.to_string(), Arc::new(YieldTool::new(schema)))
            .await;
        self.allow_tool(YIELD_TOOL);
    }

    /// Whether [`Self::take_structured_output`] still has an answer or a failure to give.
    pub fn owes_structured_output(&self) -> bool {
        yield_result::schema_for(&self.session.id).is_some()
    }

    /// The answer of a run that required one, or why there is none. `None` when
    /// this session has no output schema.
    pub fn take_structured_output(&mut self) -> Option<Result<serde_json::Value>> {
        yield_result::take_answer(&self.session.id)
    }

    /// Whether the tool round that just finished also finished the turn.
    pub(super) fn round_ends_turn(&mut self) -> Result<bool> {
        if self.finalize_a2ui_round()? {
            return Ok(true);
        }
        let Some(text) = yield_result::take_submitted(&self.session.id) else {
            return Ok(false);
        };
        logging::info("Turn complete - the structured result was submitted");
        // The transcript ends with the answer, as after any other turn.
        self.add_message(
            Role::Assistant,
            vec![ContentBlock::Text {
                text: text.clone(),
                cache_control: None,
            }],
        );
        self.turn_state.set_final_text(&text);
        self.turn_state.finish(TurnOutcome::Stop)?;
        self.save_session()?;
        Ok(true)
    }

    /// End the line of an answer that was printed, before the turn goes on with
    /// the next one.
    pub(super) fn end_printed_answer(print_output: bool) {
        if print_output {
            println!();
        }
    }

    /// Whether a turn the model ended has to go on: for an active goal, or for a
    /// structured result it has not handed in.
    pub(super) fn maybe_continue_run(&mut self) -> Result<bool> {
        if self.maybe_continue_goal()? {
            return Ok(true);
        }
        if self.is_graceful_shutdown() || !yield_result::still_owed(&self.session.id, || self.closing_text()) {
            return Ok(false);
        }
        self.add_message_with_display_role(
            Role::User,
            vec![ContentBlock::Text {
                text: ANSWER_OWED.to_string(),
                cache_control: None,
            }],
            Some(crate::session::StoredDisplayRole::System),
        );
        self.save_session()?;
        logging::info("Turn ended without its structured result; asking for it");
        Ok(true)
    }

    /// What the model wrote to end this turn; `None` when it wrote nothing, so an
    /// earlier turn's text is never taken for this one's.
    fn closing_text(&self) -> Option<String> {
        let last = self.session.active_context().last().map(|message| message.role.clone());
        if last != Some(Role::Assistant) {
            return None;
        }
        self.last_assistant_text()
    }
}
