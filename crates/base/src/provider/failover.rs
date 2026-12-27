use super::*;
use crate::config::{Config, Managed, ModelRole, NamedProviderConfig, resolve_role_model};
use horon_agent_provider_core::FailoverDecision;

/// Where a request goes when its provider profile cannot serve it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailoverTarget {
    pub model: String,
    /// Same endpoint as the failed profile, reached with another credential.
    pub same_provider: bool,
}

/// One `[providers.<name>]` profile and whether a failed request may move to it.
#[derive(Debug)]
pub struct FailoverCandidate {
    pub profile: String,
    /// The target, or why this profile is passed over.
    pub target: Result<FailoverTarget>,
}

/// Every configured profile in the order a failed request tries them.
///
/// `failed` names the profiles this turn already gave up on, the current one
/// last. Another credential for the same endpoint comes first (the switch keeps
/// the provider), then a profile that lists the model the session runs, then the
/// rest; ties keep the order of the profile names. Only `[providers.<name>]`
/// tables are candidates: a built-in profile that merely finds a key in the
/// environment was never set up to receive this session's prompts.
pub fn failover_candidates(managed: &Managed<'_>, failed: &[String], model: &str) -> Vec<FailoverCandidate> {
    let config = managed.config;
    let mut candidates: Vec<FailoverCandidate> = config
        .providers
        .iter()
        .filter(|(name, _)| !failed.contains(*name))
        .map(|(name, profile)| FailoverCandidate {
            profile: name.clone(),
            target: failover_target(managed, failed, model, name, profile),
        })
        .collect();
    candidates.sort_by_key(|candidate| match &candidate.target {
        Ok(target) => (!target.same_provider, target.model != model, false),
        Err(_) => (true, true, true),
    });
    candidates
}

fn failover_target(
    managed: &Managed<'_>,
    failed: &[String],
    model: &str,
    name: &str,
    profile: &NamedProviderConfig,
) -> Result<FailoverTarget> {
    let config: &Config = managed.config;
    let failed_profiles = || failed.iter().filter_map(|name| config.providers.get(name));
    if failed_profiles().any(|other| external::same_account(profile, other)) {
        anyhow::bail!("it uses the endpoint and credential that failed");
    }
    let same_provider = failed_profiles().any(|other| external::same_endpoint(profile, other));
    if same_provider && !config.provider.same_provider_account_failover {
        anyhow::bail!("provider.same_provider_account_failover is false");
    }
    let model = if profile.models.iter().any(|entry| entry.id.trim() == model) {
        model.to_string()
    } else {
        let takes_text = |input: &[String]| input.is_empty() || input.iter().any(|kind| kind == "text");
        let listed = profile.models.iter().find(|entry| takes_text(&entry.input));
        resolve_role_model(
            ModelRole::Default,
            None,
            &profile.model_roles.roles,
            profile
                .default_model
                .as_deref()
                .or(listed.map(|entry| entry.id.as_str())),
            None,
        )
        .map_err(|_| anyhow!("it names no default_model"))?
    };
    // The spec is what a later resume selects the profile by, so a name a
    // built-in provider prefix shadows would not come back to this profile.
    let spec = format!("{name}:{model}");
    if name.contains(':')
        || explicit_model_provider_prefix(&spec).is_some()
        || MultiProvider::openai_compatible_model_prefix(&spec).is_some()
    {
        anyhow::bail!("its name is also a built-in provider's, so `{spec}` does not select it");
    }
    managed.model(&spec, None)?;
    // Building reads the type, the endpoint and the credential, and sends nothing.
    external::build_named_openai_compatible_runtime(name, profile)?;
    Ok(FailoverTarget { model, same_provider })
}

impl MultiProvider {
    pub(super) fn provider_is_configured(&self, provider: ActiveProvider) -> bool {
        self.reconcile_auth_if_provider_missing(provider)
    }

    pub(super) fn summarize_error(err: &anyhow::Error) -> String {
        err.to_string()
            .lines()
            .next()
            .unwrap_or("unknown error")
            .trim()
            .to_string()
    }

    pub(super) fn classify_failover_error(err: &anyhow::Error) -> FailoverDecision {
        horon_agent_provider_core::classify_failover_error_message(&err.to_string())
    }
}
