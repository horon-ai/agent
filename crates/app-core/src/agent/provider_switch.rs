//! Moving a request to another provider profile when its own cannot serve it.
//!
//! The switch resends the conversation to a different endpoint, so it follows
//! two settings. `[provider] cross_provider_failover = "manual"` allows none.
//! Otherwise a session somebody watches gets a cancelable countdown, and a run
//! nobody watches switches only with `autonomous_failover = true`, at most
//! `autonomous_failover_max_attempts` times per prompt.

use super::super::*;
use super::ProviderErrorAction;
use crate::config::{CrossProviderFailoverMode, Managed};
use crate::provider::ProviderFailoverPrompt;
use crate::provider::failover::failover_candidates;
use crate::tool::ask_bridge::{self, AskPrompt};
use horon_agent_tool_types::{AskOption, AskQuestion};

/// How long the attached client shows the switch before it happens.
const COUNTDOWN: Duration = Duration::from_secs(3);
const COUNTDOWN_QUESTION: &str = "failover";
const RESEND: &str = "Resend now";
const STAY: &str = "Do not resend";

/// A prompt to offer, and the bound on the switches of this turn.
struct Offer {
    prompt: ProviderFailoverPrompt,
    max: u32,
}

impl Agent {
    /// Move the request to the next usable profile, or keep the error.
    ///
    /// Both turn loops discard what the failed attempt already streamed before
    /// they resend (`RetryRollback`, or a printed line for a plain run), so the
    /// answer is never doubled.
    pub(super) async fn switch_provider(
        &mut self,
        error: &anyhow::Error,
        events: Option<&mpsc::UnboundedSender<ServerEvent>>,
    ) -> ProviderErrorAction {
        let settings = &crate::config::config().provider;
        if settings.cross_provider_failover == CrossProviderFailoverMode::Manual {
            return ProviderErrorAction::Proceed;
        }
        let attended = crate::server::session_has_attached_client(&self.session.id);
        if !attended && (!settings.autonomous_failover || settings.autonomous_failover_max_attempts == 0) {
            return ProviderErrorAction::Proceed;
        }
        let Some(Offer { prompt, max }) = self.failover_offer(error).await else {
            return ProviderErrorAction::Proceed;
        };
        let (chain_id, attempt, max) = if attended {
            if !self.count_down_failover(&prompt).await {
                return ProviderErrorAction::Proceed;
            }
            // Each watched prompt that switches is its own chain, so a client
            // never takes a later switch for a repeat of an earlier one.
            let attempt = u32::try_from(self.turn_state.failed_profiles().len()).unwrap_or(u32::MAX);
            let chain_id = match self.failover_chain_id() {
                Some(chain_id) if attempt > 1 || settings.autonomous_failover => chain_id.to_string(),
                _ => self.begin_failover_chain(),
            };
            (chain_id, attempt, max)
        } else {
            match self.spend_failover_attempt(settings.autonomous_failover_max_attempts, error) {
                Ok(spent) => spent,
                Err(stopped) => return ProviderErrorAction::Stop(stopped),
            }
        };
        // The attempt is spent before the switch is applied, on purpose. A
        // refused switch leaves the route where it was, so spending after the
        // fact would let a session whose targets are all refused retry the same
        // refusal without a bound.
        let from = self.route_label();
        if let Err(refused) = crate::server::apply_failover(&prompt, self, attended).await {
            logging::warn(&format!("Provider failover was not applied: {refused}"));
            return ProviderErrorAction::Proceed;
        }
        self.turn_state.begin_provider();
        let to = self.route_label();
        let reason = prompt.reason;
        let text =
            format!("{from} cannot serve this prompt, so it was resent to {to} (switch {attempt} of {max}): {reason}");
        let switched = ServerEvent::FailoverSwitched {
            chain_id,
            from,
            to,
            reason,
            attempt,
            max,
        };
        self.announce_failover(&text, switched, events);
        ProviderErrorAction::Resend { attempt, max }
    }

    /// The prompt for the next profile, or `None` when the failure is not the
    /// provider's or no configured profile may take the request.
    async fn failover_offer(&mut self, error: &anyhow::Error) -> Option<Offer> {
        if let Some(prompt) = crate::provider::failover_required_from_error(error) {
            return Some(Offer {
                prompt: prompt.clone(),
                max: 1,
            });
        }
        let message = error.to_string();
        if !crate::provider::provider_cannot_serve(&message) {
            return None;
        }
        let from = self.provider.session_provider_key()?;
        let model = self.provider_model();
        if !self.turn_state.failed_profiles().contains(&from) {
            self.turn_state.record_failed_profile(from.clone());
        }
        let failed = self.turn_state.failed_profiles();
        let mut usable = failover_candidates(&Managed::current(), failed, &model)
            .into_iter()
            .filter_map(|candidate| match candidate.target {
                Ok(target) => Some((candidate.profile, target)),
                Err(reason) => {
                    logging::info(&format!(
                        "Provider failover passes over '{}': {reason}",
                        candidate.profile
                    ));
                    None
                }
            });
        let (profile, target) = usable.next()?;
        let max = u32::try_from(failed.len() + usable.count()).unwrap_or(u32::MAX);
        let tokens = {
            let messages = self.session.messages_for_provider_ref();
            let compaction = self.registry.compaction();
            let manager = compaction.read().await;
            manager.stats_with(messages).effective_tokens
        };
        Some(Offer {
            prompt: ProviderFailoverPrompt {
                from_label: format!("{from} ({model})"),
                from_provider: from,
                to_label: format!("{profile} ({})", target.model),
                target_route: Some(format!("{profile}:{}", target.model)),
                to_provider: profile,
                reason: first_line(&message),
                estimated_input_chars: tokens.saturating_mul(4),
                estimated_input_tokens: tokens,
            },
            max,
        })
    }

    /// Show the switch to the client watching this session and give it
    /// [`COUNTDOWN`] to refuse. `false` means the prompt stays where it is.
    ///
    /// Only a client that can draw the question counts down: one that cannot
    /// would have the prompt sent on without ever seeing it said.
    pub(in crate::agent) async fn count_down_failover(&self, prompt: &ProviderFailoverPrompt) -> bool {
        let Some(client) = ask_bridge::sender_for(&self.session.id) else {
            logging::info("Provider failover: the attached client cannot show a countdown, so the error stands");
            return false;
        };
        let (response_tx, response) = tokio::sync::oneshot::channel();
        let _awaiting = ask_bridge::begin_awaiting_answer(&self.session.id);
        let shown = client.send(AskPrompt {
            ask_id: crate::id::new_id(COUNTDOWN_QUESTION),
            questions: vec![countdown_question(prompt)],
            response_tx,
            session_id: self.session.id.clone(),
            tool_call_id: String::new(),
        });
        if shown.is_err() {
            return false;
        }
        tokio::select! {
            biased;
            _ = self.graceful_shutdown.notified() => false,
            // A refusal, a dismissal and a client that left all keep the prompt here.
            answer = response => answer.is_ok_and(|answers| {
                answers.iter().any(|answer| answer.selected.iter().any(|label| label == RESEND))
            }),
            _ = tokio::time::sleep(COUNTDOWN) => true,
        }
    }

    /// Spend one attempt of an unattended chain: `(chain id, attempt, cap)`, or
    /// the error that ends the turn.
    fn spend_failover_attempt(&mut self, max: u32, error: &anyhow::Error) -> anyhow::Result<(String, u32, u32)> {
        let chain_id = match self.failover_chain_id() {
            Some(chain_id) => chain_id.to_string(),
            None => self.begin_failover_chain(),
        };
        if self.consume_failover_attempt(None, max) {
            return Ok((chain_id, self.failover_attempts(), max));
        }
        let attempts = self.failover_attempts();
        let reason = if self.failover_budget_unknown() {
            "the persisted failover budget cannot be trusted"
        } else {
            "failover attempts exhausted"
        };
        anyhow::bail!(
            "Automatic provider failover stopped: {reason} after {attempts} attempt(s) in chain {chain_id} (cap {max}); last provider error: {error}"
        )
    }

    /// Tell whoever follows the session that its provider changed.
    ///
    /// `emit_session_event` records the switch in `failover-events.json` before
    /// it hands it to any sink, so a crash between the switch and delivery still
    /// re-announces it on the next start. Only a client `FailoverAck` clears
    /// that record; emitting never does. A run without a sink hears it on its
    /// own stream, or on stderr.
    fn announce_failover(
        &self,
        text: &str,
        switched: ServerEvent,
        events: Option<&mpsc::UnboundedSender<ServerEvent>>,
    ) {
        logging::warn(&format!("Provider failover: {text}"));
        let changed = ServerEvent::ModelChanged {
            id: 0,
            model: self.provider_model(),
            provider_name: Some(self.provider.display_name()),
            context_window: Some(self.provider.context_window() as u64),
            error: None,
            resolved_credential: self.provider.active_resolved_credential(),
            reasoning_effort: self.provider.reasoning_effort(),
        };
        let outcome = crate::server::emit_session_event(&self.session.id, switched.clone());
        if matches!(outcome, crate::server::EmitOutcome::Delivered) {
            crate::server::emit_session_event(&self.session.id, changed);
        } else if let Some(events) = events {
            if events.send(switched).is_ok() {
                drop(events.send(changed));
            }
        } else {
            crate::terminal_eprintln!("{text}");
        }
    }

    /// The route in use, as `<profile>:<model>` when a profile serves it.
    fn route_label(&self) -> String {
        let model = self.provider_model();
        match self.provider.session_provider_key() {
            Some(profile) => format!("{profile}:{model}"),
            None => model,
        }
    }
}

fn countdown_question(prompt: &ProviderFailoverPrompt) -> AskQuestion {
    let option = |label: &str| AskOption {
        label: label.to_string(),
        description: None,
    };
    AskQuestion {
        id: Some(COUNTDOWN_QUESTION.to_string()),
        question: format!(
            "{} is unavailable: {} This prompt (about {} tokens) goes to {} in {} seconds, and the session stays there.",
            prompt.from_label,
            prompt.reason,
            prompt.estimated_input_tokens,
            prompt.to_label,
            COUNTDOWN.as_secs(),
        ),
        header: Some("Provider failover".to_string()),
        options: vec![option(RESEND), option(STAY)],
        recommended: None,
        multi: false,
    }
}

/// The provider's own words, short enough for one line on a screen.
fn first_line(message: &str) -> String {
    let line = message.lines().next().unwrap_or("provider unavailable").trim();
    crate::util::truncate_str(line, 200).to_string()
}
