//! Which model and reasoning effort a named subagent runs on.
//!
//! The layers, strongest first, are the session's model preset (the subagent's
//! own entry, then its `all` entry), the operator's `[subagents.<name>]` table,
//! the definition's own frontmatter, the session's `/subagent_model` choice
//! (model only), and the `[agents] task_model`/`task_effort` defaults. The
//! first layer that names a value decides; `inherit` decides too, for the
//! parent session's value. No layer at all also means the parent's value, which
//! is how a subagent behaved before any of these settings existed.

use crate::config::{SUBAGENT_INHERIT, SubagentSettings, is_subagent_effort};
use horon_agent_provider_core::anthropic::{claude_short_name, newest_claude_for};

/// The layer a subagent's model or effort came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The session's `[model_presets.<name>]` entry for this subagent or `all`.
    Preset,
    /// `[subagents.<name>]` in `config.toml`.
    Setting,
    /// The definition's `model` or `effort` frontmatter.
    Definition,
    /// The session's `/subagent_model` choice.
    Session,
    /// `[agents] task_model` or `task_effort`.
    TaskDefault,
    /// Nothing named a value: the parent session's value.
    Parent,
}

impl Origin {
    /// Stable label for listings and reports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Preset => "model preset",
            Self::Setting => "subagent setting",
            Self::Definition => "definition",
            Self::Session => "session",
            Self::TaskDefault => "task default",
            Self::Parent => "parent",
        }
    }
}

/// Every layer that can name a subagent's model or effort.
#[derive(Debug, Clone, Copy, Default)]
pub struct Layers<'a> {
    /// `SessionModelPreset::subagent_layers` for this subagent.
    pub preset: [Option<&'a SubagentSettings>; 2],
    pub setting: Option<&'a SubagentSettings>,
    pub definition_model: Option<&'a str>,
    pub definition_effort: Option<&'a str>,
    pub session_model: Option<&'a str>,
    pub task_model: Option<&'a str>,
    pub task_effort: Option<&'a str>,
}

/// The model and effort a subagent asks for, before the provider applies them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    /// Model id or `role:<name>` reference; `None` keeps the parent's model.
    pub model: Option<String>,
    pub model_from: Origin,
    /// Effort level; `None` keeps the parent's effort.
    pub effort: Option<String>,
    pub effort_from: Origin,
}

/// Apply the layers in order and return the first decision for each value.
///
/// A blank value is not a decision. An effort that is not a known level is
/// skipped so a typo falls through to the next layer instead of stopping it.
pub fn select<'a>(layers: &Layers<'a>) -> Selection {
    let [own, all] = layers.preset;
    let model_of = |settings: Option<&'a SubagentSettings>| settings.and_then(|s| s.model.as_deref());
    let effort_of = |settings: Option<&'a SubagentSettings>| settings.and_then(|s| s.effort.as_deref());
    let model_layers = [
        (Origin::Preset, model_of(own)),
        (Origin::Preset, model_of(all)),
        (Origin::Setting, model_of(layers.setting)),
        (Origin::Definition, layers.definition_model),
        (Origin::Session, layers.session_model),
        (Origin::TaskDefault, layers.task_model),
    ];
    let (model, model_from) = first(model_layers, |_| true);
    let effort_layers = [
        (Origin::Preset, effort_of(own)),
        (Origin::Preset, effort_of(all)),
        (Origin::Setting, effort_of(layers.setting)),
        (Origin::Definition, layers.definition_effort),
        (Origin::TaskDefault, layers.task_effort),
    ];
    let (effort, effort_from) = first(effort_layers, is_subagent_effort);
    Selection {
        model,
        model_from,
        effort,
        effort_from,
    }
}

/// The model a definition names, as a provider that lists `offered` knows it.
///
/// Definitions written for Claude Code say `sonnet`, which is no model id
/// elsewhere: it is the newest model of that family on offer. A provider without
/// one leaves the choice to the next layer, as if the definition named none.
pub fn definition_model<'a>(named: Option<&'a str>, offered: &'a [String]) -> Option<&'a str> {
    let named = named.map(str::trim).filter(|name| !name.is_empty())?;
    if claude_short_name(named).is_some() {
        if let Some(exact) = offered.iter().find(|model| model.eq_ignore_ascii_case(named)) {
            return Some(exact.as_str());
        }
        return newest_claude_for(named, offered);
    }
    Some(named)
}

fn first<const N: usize>(layers: [(Origin, Option<&str>); N], valid: fn(&str) -> bool) -> (Option<String>, Origin) {
    for (origin, value) in layers {
        let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
            continue;
        };
        if value.eq_ignore_ascii_case(SUBAGENT_INHERIT) {
            return (None, origin);
        }
        if valid(value) {
            return (Some(value.to_string()), origin);
        }
    }
    (None, Origin::Parent)
}

/// The effort a model can apply for `requested`.
///
/// The strongest level the model offers at or below the request, else its
/// weakest level. `None` when nothing was requested or the model offers no
/// level from the standard ladder, so the parent's effort stays.
pub fn pick_effort<'a>(requested: Option<&str>, available: &[&'a str]) -> Option<&'a str> {
    let rank = |level: &str| {
        crate::config::SUBAGENT_EFFORT_LEVELS
            .iter()
            .position(|known| known.eq_ignore_ascii_case(level.trim()))
    };
    let wanted = rank(requested?)?;
    let offered = available
        .iter()
        .filter_map(|level| rank(level).map(|position| (position, *level)));
    let below = offered
        .clone()
        .filter(|(position, _)| *position <= wanted)
        .max_by_key(|(position, _)| *position);
    below
        .or_else(|| offered.min_by_key(|(position, _)| *position))
        .map(|(_, level)| level)
}
