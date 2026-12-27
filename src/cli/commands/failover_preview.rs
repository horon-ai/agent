//! `provider failover`: the failover order the current configuration produces.
//!
//! Read-only. It reads configuration, sends no model request and changes no
//! stored quota or provider selection, and prints no credential. What a turn
//! already gave up on lives in that turn, so the preview starts from a first
//! failure of the default profile.
use anyhow::Result;
use serde::Serialize;

use crate::config::{Config, CrossProviderFailoverMode, Managed, ModelRole, resolve_role_model};
use crate::provider::failover::{FailoverCandidate, failover_candidates};

#[derive(Debug, Serialize, PartialEq, Eq)]
pub(super) struct Step {
    pub(super) order: u8,
    pub(super) name: &'static str,
    pub(super) active: bool,
    /// What the step does, or why it cannot run.
    pub(super) reason: String,
}

/// One other `[providers.<name>]` profile, in the order a failure tries them.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub(super) struct Profile {
    pub(super) profile: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) model: Option<String>,
    /// Why the profile is passed over.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) excluded: Option<String>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub(super) struct Preview {
    pub(super) retry_attempts: u32,
    /// The profile the preview takes as the failing one.
    pub(super) from: Option<String>,
    pub(super) steps: Vec<Step>,
    pub(super) profiles: Vec<Profile>,
    pub(super) not_covered: &'static str,
}

const MANUAL: &str =
    "excluded: provider.cross_provider_failover is manual, so a prompt is never resent to another profile on its own";

/// The first usable candidate of one kind, as `<profile> (<model>)`.
fn first(candidates: &[FailoverCandidate], same_provider: bool) -> Option<String> {
    candidates.iter().find_map(|candidate| match &candidate.target {
        Ok(target) if target.same_provider == same_provider => {
            Some(format!("{} ({})", candidate.profile, target.model))
        }
        Ok(_) | Err(_) => None,
    })
}

pub(super) fn build(managed: &Managed<'_>, from: Option<&str>) -> Preview {
    let config: &Config = managed.config;
    let provider = &config.provider;
    let from = from.or(provider.default_provider.as_deref()).map(str::trim);
    let failing = from.and_then(|name| config.providers.get(name));
    // A profile without a model of its own leaves the others in name order.
    let model = failing.map_or_else(String::new, |profile| {
        let default = profile.default_model.as_deref();
        resolve_role_model(ModelRole::Default, None, &profile.model_roles.roles, default, None)
            .unwrap_or_else(|_| String::new())
    });
    let failed: Vec<String> = from.map(str::to_string).into_iter().collect();
    let candidates = failover_candidates(managed, &failed, &model);
    let account = first(&candidates, true);
    let cross = first(&candidates, false);
    let manual = provider.cross_provider_failover == CrossProviderFailoverMode::Manual;
    let countdown = |target: &str| {
        format!(
            "a client that shows questions counts down 3 seconds, with a way to refuse, then the prompt goes to {target}"
        )
    };

    let (account_active, account_reason) = match &account {
        _ if manual => (false, MANUAL.to_owned()),
        _ if !provider.same_provider_account_failover => (
            false,
            "excluded: provider.same_provider_account_failover is false".to_owned(),
        ),
        Some(target) => (true, countdown(target)),
        None => (
            false,
            "excluded: no other profile reaches the same endpoint with another credential".to_owned(),
        ),
    };
    let (cross_active, cross_reason) = match &cross {
        _ if manual => (false, MANUAL.to_owned()),
        Some(target) => (true, countdown(target)),
        None => (false, "excluded: no other provider profile is usable".to_owned()),
    };
    let max = provider.autonomous_failover_max_attempts;
    let (unattended_active, unattended_reason) = match account.as_ref().or(cross.as_ref()) {
        _ if manual => (false, MANUAL.to_owned()),
        _ if !provider.autonomous_failover => (
            false,
            "excluded: provider.autonomous_failover is false, so an unattended run stops with the error".to_owned(),
        ),
        _ if max == 0 => (
            false,
            "excluded: provider.autonomous_failover_max_attempts is 0".to_owned(),
        ),
        Some(target) => (
            true,
            format!("a run nobody watches switches without asking, up to {max} times per prompt, first to {target}"),
        ),
        None => (false, "excluded: no other provider profile is usable".to_owned()),
    };
    let step = |order, name, active, reason| Step {
        order,
        name,
        active,
        reason,
    };
    Preview {
        retry_attempts: provider.max_retries.max(1),
        from: from.map(str::to_string),
        steps: vec![
            step(1, "same_provider_account", account_active, account_reason),
            step(2, "cross_provider", cross_active, cross_reason),
            step(3, "unattended_switch", unattended_active, unattended_reason),
        ],
        profiles: candidates
            .into_iter()
            .map(|candidate| {
                let (model, excluded) = match candidate.target {
                    Ok(target) => (Some(target.model), None),
                    Err(reason) => (None, Some(reason.to_string())),
                };
                Profile {
                    profile: candidate.profile,
                    model,
                    excluded,
                }
            })
            .collect(),
        not_covered: "A profile's fallback_models are tried in order inside that profile first and are not listed here. A switch needs a rate limit, quota, credential, 5xx, overloaded or no-connection failure; a refused request or a connection lost halfway ends the turn.",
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
    if !preview.profiles.is_empty() {
        let from = preview.from.as_deref().unwrap_or("the active profile");
        text.push_str(&format!(
            "\nOther profiles, in the order a failure of {from} tries them:\n"
        ));
        for profile in &preview.profiles {
            let outcome = match (&profile.model, &profile.excluded) {
                (_, Some(reason)) => format!("skipped: {reason}"),
                (Some(model), None) => model.clone(),
                (None, None) => String::new(),
            };
            text.push_str(&format!("- {}: {outcome}\n", profile.profile));
        }
    }
    text.push_str(&format!("\n{}\n", preview.not_covered));
    text
}

pub(crate) fn run_provider_failover_command(json: bool) -> Result<()> {
    let preview = build(&Managed::current(), crate::judge::active_profile_name().as_deref());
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
    fn a_step_is_on_only_when_its_settings_and_the_profiles_allow_the_switch() {
        let active = |provider: &str, profiles: &str| {
            let config: Config = toml::from_str(&format!(
                "[provider]\ndefault_provider = \"main\"\n{provider}\n\n[providers.main]\ntype = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:1/v1\"\nauth = \"none\"\ndefault_model = \"m\"\n{profiles}"
            ))
            .expect("config");
            let managed = Managed {
                config: &config,
                file: &|_| None,
            };
            let preview = build(&managed, None);
            assert_eq!(preview.retry_attempts, 8);
            preview.steps.iter().map(|step| step.active).collect::<Vec<_>>()
        };
        let local = "[providers.spare]\ntype = \"openai-compatible\"\nbase_url = \"http://127.0.0.1:2/v1\"\nauth = \"none\"\ndefault_model = \"m\"\n";
        assert_eq!(active("", local), [false, true, false]);
        assert_eq!(active("autonomous_failover = true", local), [false, true, true]);
        for off in [
            "autonomous_failover = true\nautonomous_failover_max_attempts = 0",
            "autonomous_failover = false",
        ] {
            assert_eq!(active(off, local), [false, true, false], "{off}");
        }
        let manual = "autonomous_failover = true\ncross_provider_failover = \"manual\"";
        assert_eq!(active(manual, local), [false; 3]);
        // Alone, or beside a profile whose credential is missing, `main` has
        // nowhere to go.
        assert_eq!(active("autonomous_failover = true", ""), [false; 3]);
        let locked = "[providers.spare]\ntype = \"openai-compatible\"\nbase_url = \"https://spare.invalid/v1\"\ndefault_model = \"m\"\n";
        assert_eq!(active("autonomous_failover = true", locked), [false; 3]);
    }
}
