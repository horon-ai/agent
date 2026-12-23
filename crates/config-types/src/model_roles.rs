//! Model roles and the per-profile model fallback list.
//!
//! A role is a named workload-to-model mapping inside one provider profile
//! (`[providers.<name>.roles]`). Roles never select a second profile, endpoint
//! or credential; the resolution order below is the single chain every caller
//! uses, as described in `packages/docs-site/reference/provider/model.mdx` under `### Resolution order`.

use crate::SubagentSettings;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The `subagents` key that covers every subagent without its own entry.
const ALL_SUBAGENTS: &str = "all";

/// Model choices grouped under one user-defined name (`[model_presets.<name>]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SessionModelPreset {
    /// Main session model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Main session reasoning effort.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Session targets (`swarm`, `review`, `judge`, `memory`, `ambient`) by model.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub roles: BTreeMap<String, String>,
    /// Model and effort per `task` or named `swarm` subagent. `all` covers
    /// every subagent without its own entry.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub subagents: BTreeMap<String, SubagentSettings>,
}

impl SessionModelPreset {
    /// The preset's own entry for `role`, then its `all` entry.
    pub fn subagent_layers(&self, role: &str) -> [Option<&SubagentSettings>; 2] {
        [self.subagents.get(role), self.all_subagents()]
    }

    /// The `all` entry.
    pub fn all_subagents(&self) -> Option<&SubagentSettings> {
        self.subagents.get(ALL_SUBAGENTS)
    }

    /// The subagents listed by name, without the `all` entry.
    pub fn named_subagents(&self) -> impl Iterator<Item = &str> {
        self.subagents
            .keys()
            .map(String::as_str)
            .filter(|name| *name != ALL_SUBAGENTS)
    }
}

/// A workload that can name its own model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelRole {
    /// Every turn of the session unless a more specific role applies.
    Default,
    /// Planning turns, written before execution hands off.
    Plan,
    /// Cheap auxiliary work: compaction summaries, titles, classification.
    Aux,
    /// Typed judgments: a calibrated probability, label or level instead of
    /// free text. Falls back to `aux` first because a judgment is the same
    /// class of cheap side task, then to `default`.
    Judge,
    /// Image generation and editing. This is the one role that names a model
    /// which does not speak Chat Completions: its caller posts to
    /// `/images/generations` on the same profile. It has no inherited fallback,
    /// because a text model cannot answer an image request.
    Image,
}

impl ModelRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Plan => "plan",
            Self::Aux => "aux",
            Self::Judge => "judge",
            Self::Image => "image",
        }
    }

    /// The roles this role inherits from, closest first, excluding itself.
    ///
    /// Resolving through this list is what keeps one chain in
    /// [`resolve_role_model`]: a role only declares which other role entries
    /// stand in for it, and the shared function keeps the order.
    pub fn fallback_roles(self) -> &'static [Self] {
        match self {
            Self::Default => &[],
            Self::Plan => &[Self::Default],
            Self::Aux => &[Self::Default],
            Self::Judge => &[Self::Aux, Self::Default],
            // Deliberately empty: falling back to a text model would send an
            // image request to a model that cannot answer it. An unset `image`
            // entry means image generation is unavailable, which the tool
            // reports, rather than a call that always fails at the endpoint.
            Self::Image => &[],
        }
    }
}

impl ModelRole {
    /// Whether a text-model default is a valid substitute for this role.
    ///
    /// Every role here speaks Chat Completions, so a text default is a working
    /// answer for all of them except `image`: that role names a model whose
    /// caller posts an image request, and a chat model cannot answer it. The
    /// distinction has to be stated once, in the resolution function's own
    /// terms, rather than by each caller checking the role.
    pub fn accepts_text_default(self) -> bool {
        !matches!(self, Self::Image)
    }

    /// Environment key that overrides this role for one launch.
    ///
    /// The CLI sets it from `--role <name>=<model>` and the config loader reads
    /// it before anything resolves a role. It is never written back to the file
    /// because a settings save reads the file layer only, so the override lasts
    /// exactly as long as the process that set it.
    pub fn launch_env_key(self) -> &'static str {
        match self {
            Self::Default => "HORON_AGENT_MODEL_ROLE_DEFAULT",
            Self::Plan => "HORON_AGENT_MODEL_ROLE_PLAN",
            Self::Aux => "HORON_AGENT_MODEL_ROLE_AUX",
            Self::Judge => "HORON_AGENT_MODEL_ROLE_JUDGE",
            Self::Image => "HORON_AGENT_MODEL_ROLE_IMAGE",
        }
    }
}

impl std::fmt::Display for ModelRole {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The `[providers.<name>.roles]` table.
///
/// An unset entry inherits from the next step of the resolution chain instead of
/// failing, so a profile without a role table resolves every role to the model
/// this build already picks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelRoles {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aux: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub judge: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

impl ModelRoles {
    pub fn is_empty(&self) -> bool {
        self.default.is_none()
            && self.plan.is_none()
            && self.aux.is_none()
            && self.judge.is_none()
            && self.image.is_none()
    }

    /// Set one role entry, replacing what the config file declared.
    ///
    /// Only the launch override layer writes here: it patches the loaded config
    /// from the `--role` environment keys, so the value is used by every
    /// resolver for this process and never persisted.
    pub fn set(&mut self, role: ModelRole, model: impl Into<String>) {
        let model = model.into();
        match role {
            ModelRole::Default => self.default = Some(model),
            ModelRole::Plan => self.plan = Some(model),
            ModelRole::Aux => self.aux = Some(model),
            ModelRole::Judge => self.judge = Some(model),
            ModelRole::Image => self.image = Some(model),
        }
    }

    /// The entry of `role` itself, without the resolution chain.
    pub fn value_for(&self, role: ModelRole) -> Option<&str> {
        match role {
            ModelRole::Default => self.default.as_deref(),
            ModelRole::Plan => self.plan.as_deref(),
            ModelRole::Aux => self.aux.as_deref(),
            ModelRole::Judge => self.judge.as_deref(),
            ModelRole::Image => self.image.as_deref(),
        }
    }
}

/// The role keys and the model fallback list of one provider profile.
///
/// It is flattened into `NamedProviderConfig`, so both keys sit directly on
/// `[providers.<name>]` and a configuration file that mentions neither
/// serializes and resolves exactly as before.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelRoleConfig {
    /// Ordered model ids tried after the retry budget of a retryable error is
    /// spent, once per entry, before account and provider failover.
    #[serde(default, alias = "fallback-models", skip_serializing_if = "Vec::is_empty")]
    pub fallback_models: Vec<String>,
    #[serde(default, skip_serializing_if = "ModelRoles::is_empty")]
    pub roles: ModelRoles,
}

impl ModelRoleConfig {
    /// The fallback entries that name a model, with surrounding whitespace removed.
    ///
    /// Blank entries are dropped rather than attempted: an empty string is
    /// "unset" everywhere else in this configuration too.
    pub fn fallback_models(&self) -> Vec<&str> {
        self.fallback_models
            .iter()
            .map(|model| model.trim())
            .filter(|model| !model.is_empty())
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.fallback_models.is_empty() && self.roles.is_empty()
    }
}

/// Why a role could not be resolved to a bare model id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoleResolutionError {
    /// A role entry carried a route prefix such as `openai:` instead of a bare
    /// model id. A role must not move the request to another profile.
    RoutePrefix {
        role: ModelRole,
        value: String,
        prefix: String,
    },
    /// Every step of the chain was empty.
    Unresolved { role: ModelRole },
}

impl std::fmt::Display for RoleResolutionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RoutePrefix { role, value, prefix } => write!(
                formatter,
                "model role `{role}` must name a bare model id inside its provider profile, but `{value}` carries the route prefix `{prefix}:`",
            ),
            Self::Unresolved { role } => {
                let inherited = role
                    .fallback_roles()
                    .iter()
                    .map(|role| format!("`roles.{role}`"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let inherited = if inherited.is_empty() {
                    String::new()
                } else {
                    format!("{inherited}, ")
                };
                write!(
                    formatter,
                    "no model resolved for role `{role}`: the run override, `roles.{role}`, {inherited}the profile `default_model`, and `[provider] default_model` were all empty",
                )
            }
        }
    }
}

impl std::error::Error for RoleResolutionError {}

/// Resolve the model a role asks for.
///
/// The first step that yields a non-empty value wins: the run override, the
/// role's own entry, each role in [`ModelRole::fallback_roles`] in order, the
/// profile `default_model`, then `[provider] default_model`. An empty string
/// counts as unset at every step, and a step that resolves nothing ends in an
/// error naming the role.
///
/// Only the `roles` steps refuse a route prefix. The other three are the
/// chain this build already resolves, where a `--model` value such as
/// `<profile>:<model>` is consumed by the existing prefix handling before it
/// reaches a role, so refusing it here would change today's behaviour.
pub fn resolve_role_model(
    role: ModelRole,
    run_override: Option<&str>,
    roles: &ModelRoles,
    profile_default_model: Option<&str>,
    provider_default_model: Option<&str>,
) -> Result<String, RoleResolutionError> {
    if let Some(value) = usable(run_override) {
        return Ok(value.to_string());
    }
    if let Some(value) = usable(roles.value_for(role)) {
        return role_model(role, value);
    }
    // The role's own entry already had its turn above, so the fallback walk
    // never reads it twice: a role that inherits from itself is unrepresentable.
    for inherited in role.fallback_roles() {
        if let Some(value) = usable(roles.value_for(*inherited)) {
            return role_model(role, value);
        }
    }
    // A role that cannot use a text model says so, and then no default is a
    // substitute for its own entry: `image` without `roles.image` is "not
    // configured", not "send an image request to the chat model".
    if role.accepts_text_default() {
        if let Some(value) = usable(profile_default_model) {
            return Ok(value.to_string());
        }
        if let Some(value) = usable(provider_default_model) {
            return Ok(value.to_string());
        }
    }
    Err(RoleResolutionError::Unresolved { role })
}

fn role_model(role: ModelRole, value: &str) -> Result<String, RoleResolutionError> {
    match route_prefix(value) {
        Some(prefix) => Err(RoleResolutionError::RoutePrefix {
            role,
            value: value.to_string(),
            prefix: prefix.to_string(),
        }),
        None => Ok(value.to_string()),
    }
}

/// The `<name>:` prefix of a route spec, if the value carries one.
fn route_prefix(value: &str) -> Option<&str> {
    let (prefix, _rest) = value.split_once(':')?;
    let named = !prefix.is_empty()
        && prefix
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.'));
    named.then_some(prefix)
}

/// A trimmed value that is not empty; an empty string counts as unset.
fn usable(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}
