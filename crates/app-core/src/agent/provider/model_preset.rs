//! `[model_presets.<name>]`: the main model and effort, the session worker
//! targets and the subagent entries chosen under one name.
//!
//! A session keeps the preset's name. Its main model, effort and worker targets
//! are set once when the preset is applied; subagent entries are read from the
//! configuration each time a subagent starts.

use super::Agent;
use crate::config::{Config, SessionModelPreset};
use crate::session::AgentModelOverrides;
use anyhow::{Result, bail};
use std::sync::atomic::{AtomicBool, Ordering};

/// Set when the launch named its own model, which a default preset then keeps.
static LAUNCH_MODEL_PINNED: AtomicBool = AtomicBool::new(false);

/// Fail when applying `preset` would change what the administrator fixed.
fn check_managed_preset(preset: &SessionModelPreset, keep_model: bool) -> Result<()> {
    let managed = crate::config::Managed::current();
    let profile = crate::judge::active_profile_name();
    if let Some(model) = preset.model.as_deref().filter(|_| !keep_model) {
        managed.model(model, profile.as_deref())?;
    }
    if let Some(effort) = preset.effort.as_deref() {
        managed.effort(effort, profile.as_deref())?;
    }
    for (role, model) in &preset.roles {
        managed.worker_model(role, model)?;
    }
    for (name, settings) in &preset.subagents {
        managed.subagent(name, settings.model.as_deref(), settings.effort.as_deref())?;
    }
    Ok(())
}

impl Agent {
    /// Record whether this process was started with an explicit model.
    pub fn set_launch_model_pinned(pinned: bool) {
        LAUNCH_MODEL_PINNED.store(pinned, Ordering::Relaxed);
    }

    /// Check a preset against this session, returning the subagent names it
    /// lists that no definition has. `keep_model` leaves the main model alone.
    fn check_model_preset(&self, preset: &SessionModelPreset, keep_model: bool) -> Result<Vec<String>> {
        let models = self.available_models_for_switching();
        let current = self.provider.model();
        let validate_model = |model: &str| {
            if model.is_empty() || (model != current && !models.iter().any(|available| available == model)) {
                bail!("Model '{model}' is unavailable in the active provider profile");
            }
            Ok(())
        };
        for (role, model) in &preset.roles {
            if !matches!(role.as_str(), "swarm" | "review" | "judge" | "memory" | "ambient") {
                bail!("Unknown model preset role: {role}");
            }
            if model != "inherit" {
                validate_model(model)?;
            }
        }
        for (name, settings) in &preset.subagents {
            match settings.model.as_deref().map(str::trim) {
                None => {}
                Some(model) if model.eq_ignore_ascii_case(crate::config::SUBAGENT_INHERIT) => {}
                Some(model) if model.starts_with("role:") => {
                    crate::agent::prewalk::concrete_model_id(model)?;
                }
                Some(model) => validate_model(model)?,
            }
            if let Some(effort) = settings.effort.as_deref().map(str::trim)
                && !effort.eq_ignore_ascii_case(crate::config::SUBAGENT_INHERIT)
                && !crate::config::is_subagent_effort(effort)
            {
                bail!("Unknown reasoning effort '{effort}' for subagent '{name}'");
            }
        }
        let main = preset.model.as_deref().filter(|_| !keep_model);
        if let Some(model) = main {
            validate_model(model)?;
        }
        if main.is_some() || preset.effort.is_some() {
            // Validate model-dependent effort on an isolated provider before changing the session.
            let candidate = self.provider_fork();
            if let Some(model) = main {
                candidate.set_model(model)?;
                if candidate.model() != model {
                    bail!("Model '{model}' cannot be selected inside the active provider profile");
                }
            }
            if let Some(effort) = preset.effort.as_deref() {
                if candidate.available_efforts().contains(&effort) {
                    candidate.set_reasoning_effort(effort)?;
                } else if !keep_model {
                    bail!("Reasoning effort '{effort}' is unavailable for the preset model");
                }
            }
        }
        if preset.subagents.is_empty() {
            return Ok(Vec::new());
        }
        let roots = crate::agent_defs::store::Roots {
            project: crate::agent_defs::trusted_project_root(self.working_dir().map(std::path::Path::new)),
            home: crate::storage::horon_agent_dir()?,
        };
        let known = roots.discover();
        Ok(preset
            .named_subagents()
            .filter(|name| !known.iter().any(|agent| agent.name == *name))
            .map(str::to_string)
            .collect())
    }

    /// Apply `[model_presets.<name>]` from the configuration, keeping a model
    /// the launch named. See `Agent::model_preset`.
    pub fn apply_named_model_preset(&mut self, name: &str) -> Result<Vec<String>> {
        let preset = crate::config::config()
            .model_presets
            .get(name)
            .ok_or_else(|| anyhow::anyhow!("Unknown model preset: {name}"))?;
        self.model_preset(name, preset, true, LAUNCH_MODEL_PINNED.load(Ordering::Relaxed))
    }

    /// Preview or apply the preset saved as `name`. `keep_model` applies all of
    /// it but the main model, for a launch that named one. Returns the subagent
    /// entries that match no definition.
    pub(crate) fn model_preset(
        &mut self,
        name: &str,
        preset: &SessionModelPreset,
        apply: bool,
        keep_model: bool,
    ) -> Result<Vec<String>> {
        let unknown = self.check_model_preset(preset, keep_model)?;
        if !apply {
            return Ok(unknown);
        }
        check_managed_preset(preset, keep_model)?;
        let previous = self.active_preset_roles();
        if let Some(model) = preset.model.as_deref().filter(|_| !keep_model) {
            self.set_model(model)?;
        }
        if let Some(effort) = preset.effort.as_deref()
            && self.provider.available_efforts().contains(&effort)
        {
            self.set_reasoning_effort(effort)?;
        }
        self.session.model_preset = Some(name.to_string());
        self.rebind_task_parent();
        self.session.save_prepared()?;
        self.session.replace_agent_model_overrides(&previous, &preset.roles)?;
        self.save_session()?;
        Ok(unknown)
    }

    /// Stop using the active preset. The main model and effort stay; the
    /// preset's worker targets and subagent entries no longer apply.
    pub(crate) fn clear_model_preset(&mut self) -> Result<Option<String>> {
        let roles = self.active_preset_roles();
        self.drop_model_preset(&roles)
    }

    /// Remove the preset `name` from the configuration and stop using it if it
    /// is active. A failed removal leaves the session as it was.
    pub(crate) fn delete_model_preset(&mut self, name: &str) -> Result<bool> {
        // Read before the delete: dropping needs the preset's own worker targets.
        let roles = self.active_preset_roles();
        if !Config::delete_model_preset(name)? {
            return Ok(false);
        }
        if self.session.model_preset.as_deref() == Some(name) {
            self.drop_model_preset(&roles)?;
        }
        Ok(true)
    }

    fn drop_model_preset(&mut self, roles: &AgentModelOverrides) -> Result<Option<String>> {
        let Some(name) = self.session.model_preset.take() else {
            return Ok(None);
        };
        self.rebind_task_parent();
        self.session.save_prepared()?;
        self.session
            .replace_agent_model_overrides(roles, &AgentModelOverrides::new())?;
        self.save_session()?;
        Ok(Some(name))
    }

    /// Record that the session's choices are the preset `name`, which was just
    /// saved from them.
    pub(crate) fn adopt_model_preset(&mut self, name: &str) -> Result<()> {
        self.session.model_preset = Some(name.to_string());
        self.rebind_task_parent();
        self.save_session()
    }

    pub(crate) fn model_preset_name(&self) -> Option<String> {
        self.session.model_preset.clone()
    }

    /// A worker follows its coordinator's preset when it spawns workers itself.
    pub(crate) fn inherit_model_preset(&mut self, preset: Option<String>) {
        self.session.model_preset = preset;
        self.rebind_task_parent();
    }

    /// The session's current choices as a preset: its model, effort and worker
    /// targets, and every subagent setting in force.
    pub(crate) fn capture_model_preset(&mut self) -> Result<SessionModelPreset> {
        self.session.refresh_agent_model_overrides()?;
        let config = Config::load();
        let active = self
            .session
            .model_preset
            .as_deref()
            .and_then(|name| config.model_presets.get(name));
        let all = active.and_then(SessionModelPreset::all_subagents);
        // The active preset's `all` entry wins over `[subagents]`, so a table it
        // covers is not carried over to outrank it in the saved preset.
        let mut subagents = config.subagents.clone();
        for settings in subagents.values_mut() {
            if all.is_some_and(|all| all.model.is_some()) {
                settings.model = None;
            }
            if all.is_some_and(|all| all.effort.is_some()) {
                settings.effort = None;
            }
        }
        for (name, settings) in active.iter().flat_map(|preset| &preset.subagents) {
            let entry = subagents.entry(name.clone()).or_default();
            entry.model = settings.model.clone().or(entry.model.take());
            entry.effort = settings.effort.clone().or(entry.effort.take());
        }
        subagents.retain(|_, settings| !settings.is_empty());
        Ok(SessionModelPreset {
            model: Some(self.provider_model()).filter(|model| !model.is_empty()),
            effort: self.provider.reasoning_effort(),
            roles: self.session.agent_model_overrides.clone(),
            subagents,
        })
    }

    /// Give a new top-level session the configured default preset, before its
    /// model is recorded and anything is saved. A preset that does not fit the
    /// active profile is skipped with a warning.
    pub(crate) fn apply_default_model_preset(&mut self) {
        let config = crate::config::config();
        let Some(name) = config.agents.model_preset.as_deref() else {
            return;
        };
        let keep_model = LAUNCH_MODEL_PINNED.load(Ordering::Relaxed);
        let before = (self.provider.model(), self.provider.reasoning_effort());
        let applied = match config.model_presets.get(name) {
            Some(preset) => self.check_model_preset(preset, keep_model).and_then(|_| {
                check_managed_preset(preset, keep_model)?;
                if let Some(model) = preset.model.as_deref().filter(|_| !keep_model) {
                    crate::provider::set_model_with_auth_refresh(self.provider.as_ref(), model)?;
                }
                if let Some(effort) = preset.effort.as_deref()
                    && self.provider.available_efforts().contains(&effort)
                {
                    self.provider.set_reasoning_effort(effort)?;
                    self.session.reasoning_effort = self.provider.reasoning_effort();
                    self.session.reasoning_effort_pinned = true;
                    self.reasoning_effort_pinned = true;
                    crate::session_effort::record_session_effort(
                        &self.session.id,
                        self.session.reasoning_effort.as_deref(),
                    );
                }
                self.session.agent_model_overrides = preset.roles.clone();
                Ok(())
            }),
            None => Err(anyhow::anyhow!("no [model_presets.{name}] table")),
        };
        match applied {
            Ok(()) => {
                self.cold_mut().model_before_preset = Some(before);
                self.session.model_preset = Some(name.to_string());
                self.rebind_task_parent();
                self.refresh_compaction_budget();
            }
            Err(error) => crate::logging::warn(&format!("Default model preset '{name}' not applied: {error}")),
        }
    }

    /// A restored session that stored no model or effort must not pick up the
    /// ones a default preset gave this agent. The caller and the tools share the
    /// provider, so it is set back in place before the session's own choices are
    /// applied.
    pub(crate) fn release_default_model_preset(&mut self) {
        let Some((model, effort)) = self.cold.as_deref_mut().and_then(|c| c.model_before_preset.take()) else {
            return;
        };
        let restored = self.provider.restore_model(&model).and_then(|()| {
            if self.provider.reasoning_effort() == effort {
                return Ok(());
            }
            self.provider.set_reasoning_effort(effort.as_deref().unwrap_or(""))
        });
        if let Err(error) = restored {
            crate::logging::warn(&format!("Default model preset not released: {error}"));
        }
        self.refresh_compaction_budget();
    }

    fn active_preset_roles(&self) -> AgentModelOverrides {
        self.session
            .model_preset
            .as_deref()
            .and_then(|name| crate::config::config().model_presets.get(name))
            .map_or_else(AgentModelOverrides::new, |preset| preset.roles.clone())
    }

    pub(super) fn rebind_task_parent(&self) {
        crate::tool::bind_task_parent(
            &self.session,
            &self.provider,
            self.persistent_runtime,
            &self.soft_interrupt_queue,
        );
    }
}

#[cfg(test)]
mod tests;
