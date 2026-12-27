use super::*;

#[path = "model_fallback.rs"]
mod model_fallback;
pub(crate) use model_fallback::profile_fallback_models;
#[path = "provider_switch.rs"]
mod provider_switch;

/// What the turn loop should do after a provider error.
pub(super) enum ProviderErrorAction {
    /// Resend the request: the model or provider changed, or a bounded
    /// rate-limit wait just elapsed. `attempt`/`max` describe that recovery
    /// attempt.
    Resend { attempt: u32, max: u32 },
    /// Fall through to the loop's pre-existing error handling.
    Proceed,
    /// End the turn with this error.
    Stop(anyhow::Error),
}

impl Agent {
    /// Start the failover attempt chain a new user prompt owns.
    ///
    /// Retries inside one turn keep this chain, so the cap counts switches per
    /// prompt rather than per process. With automatic failover off nothing is
    /// written: no attempt can be spent and every turn would otherwise pay for
    /// a state file it never reads.
    pub(super) fn begin_failover_chain_for_prompt(&mut self) {
        self.restore_model_fallback();
        if crate::config::config().provider.autonomous_failover {
            let _ = self.begin_failover_chain();
        }
    }

    /// `Retry-After` the provider already parsed out of its response headers.
    ///
    /// A turn loop never holds a `HeaderMap`: the runtimes convert the header
    /// into `StreamError::retry_after_secs` before the error reaches the loop,
    /// so this is the header's value and not a guess read back out of the text.
    fn retry_after_hint(error: &anyhow::Error) -> Option<Duration> {
        error
            .downcast_ref::<StreamError>()
            .and_then(|stream_error| stream_error.retry_after_secs)
            .map(Duration::from_secs)
            .or_else(|| horon_agent_provider_core::retry_after::retry_after_from_error(error))
    }

    /// The retry decision for a rate-limit rejection, or `None` when the error
    /// is not one.
    pub(super) fn rate_limit_decision(error: &anyhow::Error) -> Option<crate::network_retry::RetryAfterDecision> {
        crate::network_retry::classify_rate_limit_error(error.as_ref())?;
        let provider = &crate::config::config().provider;
        Some(crate::network_retry::retry_after_decision(
            Self::retry_after_hint(error),
            provider.retry_backoff_cap_secs,
            provider.autonomous_failover,
        ))
    }

    /// Apply the provider-error policy for one failed request.
    ///
    /// The profile's own means come first: a rate-limit rejection waits at most
    /// `retry_backoff_cap_secs` and spends `max_retries`, then the profile's
    /// `fallback_models` run out. Only then may the request move to another
    /// profile ([`Self::switch_provider`]). Every other error keeps the loop's
    /// own handling, compaction for a prompt that is too long included.
    ///
    /// `events` is the turn's stream, for a run whose session has no sink.
    pub(super) async fn handle_provider_error(
        &mut self,
        error: &anyhow::Error,
        events: Option<&mpsc::UnboundedSender<ServerEvent>>,
    ) -> ProviderErrorAction {
        // A typed failover prompt decides on its own first. Its display text
        // usually quotes the provider reason ("429 ..."), so classifying it as
        // a rate limit would add a wait the attended countdown path never had.
        let action = if crate::provider::failover_required_from_error(error).is_some() {
            self.model_fallback_or_proceed(error)
        } else {
            self.recover_within_profile(error, events).await
        };
        if !matches!(action, ProviderErrorAction::Proceed) {
            return action;
        }
        self.switch_provider(error, events).await
    }

    /// The part of [`Self::handle_provider_error`] that stays on the profile,
    /// except for a rate limit an unattended run may leave instead of waiting.
    async fn recover_within_profile(
        &mut self,
        error: &anyhow::Error,
        events: Option<&mpsc::UnboundedSender<ServerEvent>>,
    ) -> ProviderErrorAction {
        let Some(decision) = Self::rate_limit_decision(error) else {
            // A transport or server error alone does not authorize replaying the request.
            return self.model_fallback_or_proceed(error);
        };
        let provider = &crate::config::config().provider;
        let wait = match decision {
            crate::network_retry::RetryAfterDecision::Wait(delay) => Some(delay),
            crate::network_retry::RetryAfterDecision::FailoverInstead => {
                // The next model is a cheaper move than another account or
                // provider: it resends the same input to the same endpoint.
                if let Some(action) = self.try_model_fallback(error) {
                    return action;
                }
                if !crate::server::session_has_attached_client(&self.session.id) {
                    let action = self.switch_provider(error, events).await;
                    if !matches!(action, ProviderErrorAction::Proceed) {
                        return action;
                    }
                }
                // Nowhere to switch to: wait at the cap instead of the longer
                // delay the provider asked for.
                Some(Duration::from_secs(provider.retry_backoff_cap_secs))
            }
            crate::network_retry::RetryAfterDecision::Backoff => Self::retry_after_hint(error).map(|_| {
                let attempt = self.turn_state.rate_limit_retries().saturating_add(1);
                let cap = Duration::from_secs(provider.retry_backoff_cap_secs.max(1));
                horon_agent_provider_core::attempt_tracker::retry_backoff_delay(attempt, 250).min(cap)
            }),
        };
        // The configured maximum includes the original request. The turn
        // counter only records resends, and zero disables them just like one.
        let retry_limit = provider.max_retries.saturating_sub(1);
        match wait {
            Some(_) if self.turn_state.rate_limit_retries() >= retry_limit => self.model_fallback_or_proceed(error),
            Some(delay) => {
                let attempt = self.turn_state.record_rate_limit_retry();
                logging::info(&format!(
                    "Rate limited: waiting {:.1}s before retry {}/{}",
                    delay.as_secs_f64(),
                    attempt,
                    retry_limit
                ));
                tokio::time::sleep(delay).await;
                ProviderErrorAction::Resend {
                    attempt,
                    max: retry_limit,
                }
            }
            None => ProviderErrorAction::Proceed,
        }
    }
}
