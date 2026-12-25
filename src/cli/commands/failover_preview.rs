//! `provider failover`: the failover order the current configuration produces.
//!
//! Read-only. It reads configuration, sends no model request and changes no
//! stored account, quota or provider selection, and prints no credential. Quota
//! cooldowns and per-account state live in a running daemon's memory, so they
//! are not part of this preview.
//!
//! This version reads the settings below but raises no switch from a failed
//! request, so every step is inactive; the preview says so instead of promising
//! a switch that never comes.
use anyhow::Result;
use serde::Serialize;

use crate::config::{CrossProviderFailoverMode, ProviderConfig};

#[derive(Debug, Serialize, PartialEq, Eq)]
pub(super) struct Step {
    pub(super) order: u8,
    pub(super) name: &'static str,
    pub(super) active: bool,
    /// Why the step cannot run, or the condition that limits it.
    pub(super) reason: String,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub(super) struct Preview {
    pub(super) retry_attempts: u32,
    pub(super) steps: Vec<Step>,
    pub(super) not_covered: &'static str,
}

const UNAVAILABLE: &str = "not available in this version, whatever the setting says";

pub(super) fn build(provider: &ProviderConfig) -> Preview {
    let account = Step {
        order: 1,
        name: "same_provider_account",
        active: false,
        reason: if provider.same_provider_account_failover {
            format!("{UNAVAILABLE}: a failed request is not retried with another account")
        } else {
            "excluded: provider.same_provider_account_failover is false".to_owned()
        },
    };
    let cross_configured = provider.cross_provider_failover != CrossProviderFailoverMode::Manual;
    let cross_reason = if cross_configured {
        format!("{UNAVAILABLE}: the turn ends with the provider's error, so switch with --provider-profile or /model")
    } else {
        "excluded: provider.cross_provider_failover is manual, so a prompt is never resent to another provider on its own"
            .to_owned()
    };
    let cross = Step {
        order: 2,
        name: "cross_provider",
        active: false,
        reason: cross_reason,
    };
    let unattended_reason = if !cross_configured {
        "excluded: cross-provider failover is off".to_owned()
    } else if !provider.autonomous_failover {
        "excluded: provider.autonomous_failover is false, so an unattended run stops with the error".to_owned()
    } else if provider.autonomous_failover_max_attempts == 0 {
        "excluded: provider.autonomous_failover_max_attempts is 0".to_owned()
    } else {
        format!("{UNAVAILABLE}: an unattended run stops with the provider's error")
    };
    let unattended = Step {
        order: 3,
        name: "unattended_switch",
        active: false,
        reason: unattended_reason,
    };
    Preview {
        retry_attempts: provider.max_retries.max(1),
        steps: vec![account, cross, unattended],
        not_covered: "A profile's fallback_models are tried in order inside that profile and are not listed here. Quota cooldowns are held by a running daemon, so this preview does not show them.",
    }
}

pub(super) fn render(preview: &Preview) -> String {
    let mut text = format!(
        "Rate limit with Retry-After: up to {} attempts including the first.\n\nFailover order:\n",
        preview.retry_attempts
    );
    for step in &preview.steps {
        let state = if step.active { "on " } else { "off" };
        text.push_str(&format!("{}. [{state}] {}: {}\n", step.order, step.name, step.reason));
    }
    text.push_str(&format!("\n{}\n", preview.not_covered));
    text
}

pub(crate) fn run_provider_failover_command(json: bool) -> Result<()> {
    let preview = build(&crate::config::config().provider);
    if json {
        println!("{}", serde_json::to_string_pretty(&preview)?);
    } else {
        print!("{}", render(&preview));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_setting_makes_the_preview_promise_a_switch() {
        let preview = build(&ProviderConfig {
            autonomous_failover: true,
            ..ProviderConfig::default()
        });
        assert_eq!(preview.retry_attempts, 8);
        assert_eq!(preview.steps.len(), 3);
        for step in &preview.steps {
            assert!(!step.active, "{}", step.name);
            assert!(
                step.reason.starts_with("not available in this version"),
                "{}",
                step.reason
            );
        }
        let off = build(&ProviderConfig::default());
        assert!(off.steps[2].reason.contains("autonomous_failover is false"));
    }
}
