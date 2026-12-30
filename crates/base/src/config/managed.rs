//! Settings an administrator fixes for everyone who uses a machine.
//!
//! One TOML file with the keys of `config.toml`, in a folder only an
//! administrator writes ([`path`]). Its values are put over the user's file, the
//! run overlays, the flags and the environment: tables merge key by key, any
//! other value replaces what was there.
//!
//! A mistake in the file must not lift a policy. A file that is there but cannot
//! be read or applied stops a start ([`Config::check_managed`]), and a process
//! that is running stays on what the file said before.
//!
//! What changes a setting at run time (a flag, a command, a request) asks
//! [`Managed`] first and is refused when the file says otherwise.

use super::{Config, collect_unknown_config_keys, overlay};
use crate::config::tool_surface::unknown_access_values;
use crate::config::{ModelRole, NamedProviderType, config};
use anyhow::{Context, ensure};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use toml::{Table, Value};

/// What the last file that could be applied said.
static IN_FORCE: Mutex<Option<Arc<Table>>> = Mutex::new(None);

fn in_force() -> MutexGuard<'static, Option<Arc<Table>>> {
    IN_FORCE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn path() -> PathBuf {
    horon_agent_platform::paths::managed_config_dir().join("managed.toml")
}

/// Tells one version of the file from the next, and from one that is not there
/// or cannot be reached.
pub(in crate::config) type Stamp = Result<Option<crate::skill::FileStamp>, std::io::ErrorKind>;

pub(in crate::config) fn stamp() -> Stamp {
    crate::skill::FileStamp::capture_if_file(&path()).map_err(|error| error.kind())
}

impl Config {
    /// Fail when the administrator's file is there but cannot be applied.
    ///
    /// # Errors
    /// Names the file and what is wrong in it.
    pub fn check_managed() -> anyhow::Result<()> {
        read(&path()).map(drop)
    }

    /// The administrator's file, when it fixes the setting `key`.
    pub fn managed_file_for(key: &str) -> Option<PathBuf> {
        let table = in_force().clone()?;
        find(&table, key).map(|_| path())
    }
}

/// The variable `name`, unless the file fixes the setting `key` it overrides.
pub(in crate::config) fn unfixed_env(name: &str, key: &str) -> Option<String> {
    match std::env::var(name) {
        Ok(value) if Config::managed_file_for(key).is_none() => Some(value),
        _ => None,
    }
}

/// [`Config::managed_file_for`] as a value [`Managed`] can borrow.
static FIXED_BY_FILE: fn(&str) -> Option<PathBuf> = Config::managed_file_for;

/// What the administrator fixed, asked before a flag, command or request
/// changes it. Each check passes when the file leaves the setting to the user or
/// already says what is asked for.
pub struct Managed<'a> {
    /// The configuration, with the file's values in it.
    pub config: &'a Config,
    /// The file that fixes a key, or `None` when the user may change it.
    pub file: &'a dyn Fn(&str) -> Option<PathBuf>,
}

impl Managed<'static> {
    /// The file that is in force for this process.
    pub fn current() -> Self {
        // Loading is what puts the file in force.
        Self {
            config: config(),
            file: &FIXED_BY_FILE,
        }
    }
}

impl Managed<'_> {
    /// Fail when the file fixes `key` and `changes` it.
    ///
    /// # Errors
    /// Names the setting and the file.
    pub fn keep(&self, key: &str, changes: bool) -> anyhow::Result<()> {
        if changes && let Some(path) = (self.file)(key) {
            anyhow::bail!("{key} is fixed for this machine in {}", path.display());
        }
        Ok(())
    }

    fn default_provider(&self) -> Option<&str> {
        named(self.config.provider.default_provider.as_deref())
    }

    /// Selecting the provider profile `name`.
    ///
    /// # Errors
    /// As [`Managed::keep`].
    pub fn provider(&self, name: &str) -> anyhow::Result<()> {
        self.keep(
            "provider.default_provider",
            self.default_provider() != Some(name.trim()),
        )
    }

    /// Switching to `spec`, a model id that may name its provider as
    /// `<provider>:<model>`, on `profile` or else the default one.
    ///
    /// # Errors
    /// As [`Managed::keep`].
    pub fn model(&self, spec: &str, profile: Option<&str>) -> anyhow::Result<()> {
        let spec = spec.trim();
        // A model id may hold a colon itself, so only a known provider is one.
        let prefixed = spec.split_once(':').filter(|(prefix, _)| {
            self.config.providers.contains_key(*prefix)
                || crate::provider_catalog::openai_compatible_profile_by_id(prefix).is_some()
                || matches!(*prefix, "openai" | "openai-api" | "openai-oauth")
        });
        if let Some((prefix, _)) = prefixed {
            self.provider(prefix)?;
        }
        let model = prefixed.map_or(spec, |(_, model)| model);
        let differs = |configured: Option<&str>| named(configured).is_none_or(|value| value != model && value != spec);
        self.keep(
            "provider.default_model",
            differs(self.config.provider.default_model.as_deref()),
        )?;
        let profile = prefixed
            .map(|(prefix, _)| prefix)
            .or(profile)
            .or_else(|| self.default_provider());
        let Some(profile) = profile else {
            return Ok(());
        };
        let configured = self.config.providers.get(profile);
        self.keep(
            &format!("providers.{profile}.default_model"),
            differs(configured.and_then(|profile| profile.default_model.as_deref())),
        )
    }

    /// Giving `role` of `profile` the model `model`.
    ///
    /// # Errors
    /// As [`Managed::keep`].
    pub fn role(&self, role: ModelRole, model: &str, profile: &str) -> anyhow::Result<()> {
        let configured = self
            .config
            .providers
            .get(profile)
            .and_then(|profile| profile.model_roles.roles.value_for(role));
        self.keep(
            &format!("providers.{profile}.roles.{}", role.as_str()),
            named(configured) != Some(model.trim()),
        )
    }

    /// Using the reasoning effort `effort` on `profile` or else the default one.
    ///
    /// # Errors
    /// As [`Managed::keep`].
    pub fn effort(&self, effort: &str, profile: Option<&str>) -> anyhow::Result<()> {
        let anthropic = profile
            .or_else(|| self.default_provider())
            .and_then(|name| self.config.providers.get(name))
            .is_some_and(|profile| profile.provider_type == NamedProviderType::AnthropicCompatible);
        let (key, configured) = if anthropic {
            let configured = &self.config.provider.anthropic_reasoning_effort;
            ("provider.anthropic_reasoning_effort", configured)
        } else {
            let configured = &self.config.provider.openai_reasoning_effort;
            ("provider.openai_reasoning_effort", configured)
        };
        self.keep(key, named(configured.as_deref()) != Some(effort.trim()))
    }

    /// Using the service tier `tier`.
    ///
    /// # Errors
    /// As [`Managed::keep`].
    pub fn service_tier(&self, tier: &str) -> anyhow::Result<()> {
        let standard = |tier: &str| match tier.trim().to_ascii_lowercase().as_str() {
            "fast" => "priority".to_owned(),
            "" | "default" => "off".to_owned(),
            tier => tier.to_owned(),
        };
        let configured = self.config.provider.openai_service_tier.as_deref().unwrap_or("off");
        self.keep("provider.openai_service_tier", standard(configured) != standard(tier))
    }

    /// Giving the subagent `name` this model and effort, where one is named.
    ///
    /// # Errors
    /// As [`Managed::keep`].
    pub fn subagent(&self, name: &str, model: Option<&str>, effort: Option<&str>) -> anyhow::Result<()> {
        let configured = self.config.subagents.get(name);
        if let Some(model) = model {
            let current = configured.and_then(|settings| settings.model.as_deref());
            self.keep(&format!("subagents.{name}.model"), current != Some(model))?;
        }
        if let Some(effort) = effort {
            let current = configured.and_then(|settings| settings.effort.as_deref());
            self.keep(&format!("subagents.{name}.effort"), current != Some(effort))?;
        }
        Ok(())
    }

    /// Giving every `task` subagent this default model and effort, where one is named.
    ///
    /// # Errors
    /// As [`Managed::keep`].
    pub fn task_defaults(&self, model: Option<&str>, effort: Option<&str>) -> anyhow::Result<()> {
        let agents = &self.config.agents;
        if let Some(model) = model {
            self.keep("agents.task_model", agents.task_model.as_deref() != Some(model))?;
        }
        if let Some(effort) = effort {
            self.keep("agents.task_effort", agents.task_effort.as_deref() != Some(effort))?;
        }
        Ok(())
    }

    /// Using the persona `selector`.
    ///
    /// # Errors
    /// As [`Managed::keep`].
    pub fn persona(&self, selector: &str) -> anyhow::Result<()> {
        let configured = named(self.config.persona.active.as_deref());
        self.keep("persona.active", configured != Some(selector.trim()))
    }

    /// Giving the workers of `target` (`/agents`) the model `model`.
    ///
    /// # Errors
    /// As [`Managed::keep`].
    pub fn worker_model(&self, target: &str, model: &str) -> anyhow::Result<()> {
        let Some(key) = worker_model_key(target) else {
            return Ok(());
        };
        let config = self.config;
        let configured = match target {
            "swarm" => &config.agents.swarm_model,
            "review" => &config.autoreview.model,
            "judge" => &config.autojudge.model,
            "memory" => &config.agents.memory_model,
            _ => &config.ambient.model,
        };
        self.keep(key, named(configured.as_deref()) != Some(model.trim()))
    }
}

/// The setting that names the model the workers of `target` use by default.
pub fn worker_model_key(target: &str) -> Option<&'static str> {
    match target {
        "swarm" => Some("agents.swarm_model"),
        "review" => Some("autoreview.model"),
        "judge" => Some("autojudge.model"),
        "memory" => Some("agents.memory_model"),
        "ambient" => Some("ambient.model"),
        _ => None,
    }
}

fn named(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

/// Put the administrator's settings over `config`.
pub(in crate::config) fn enforce(config: &mut Config) {
    let table = {
        let mut in_force = in_force();
        match read(&path()) {
            Ok(table) => *in_force = table.map(Arc::new),
            Err(error) => crate::logging::error(&format!("{error:#}; the settings it held before stay in force")),
        }
        in_force.clone()
    };
    let Some(table) = table else {
        return;
    };
    let applied = apply(config, &table).or_else(|error| {
        // On their own the settings are fine, so something of the user's is in
        // their way, and it is the one to give in.
        crate::logging::error(&format!(
            "Your settings do not fit those of {} and are left out: {error:#}",
            path().display()
        ));
        apply(&Config::default(), &table)
    });
    match applied {
        Ok(applied) => *config = applied,
        Err(error) => crate::logging::error(&format!("Cannot apply {}: {error:#}", path().display())),
    }
}

/// The settings of the file at `path`, or `None` when there is none.
fn read(path: &Path) -> anyhow::Result<Option<Table>> {
    let text = match crate::restricted_paths::read_regular_file(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("Cannot read {}", path.display())),
    };
    // Read from the text once, because that error names the line.
    let diagnostic = |error| overlay::parse_error("policy", path, &text, error);
    toml::from_str::<Config>(&text).map_err(diagnostic)?;
    let table = text.parse().map_err(diagnostic)?;
    check(&table).with_context(|| format!("Cannot apply {}", path.display()))?;
    Ok(Some(table))
}

fn apply(config: &Config, table: &Table) -> anyhow::Result<Config> {
    let mut document = Table::try_from(config)?;
    overlay::merge(&mut document, table.clone());
    let mut applied: Config = Value::Table(document).try_into()?;
    applied.prewalk.validate()?;
    // For a warning only, and no part of the document.
    applied
        .storage
        .unrecognized_sync
        .clone_from(&config.storage.unrecognized_sync);
    Ok(applied)
}

/// Fail unless every setting in `table` takes effect.
fn check(table: &Table) -> anyhow::Result<()> {
    for key in ["language", "timezone"] {
        // The one in `[display]` wins over it, so a user could undo it.
        ensure!(!table.contains_key(key), "write {key} under [display]");
    }
    let wanted = Value::Table(table.clone());
    let unknown = collect_unknown_config_keys(&wanted)?;
    ensure!(unknown.is_empty(), "unknown: {}", unknown.join(", "));
    let unknown = unknown_access_values(&wanted);
    ensure!(unknown.is_empty(), "{}", unknown.join("; "));

    // Many settings read a value they do not know as their default. In a user's
    // file that is lenient; here it would drop a policy without a word. A value
    // that comes back as it was written is known, and so is one that makes a
    // difference to one nobody can know.
    let applied = Value::try_from(apply(&Config::default(), table)?)?;
    let mut settings = Vec::new();
    collect_settings(&wanted, &mut Vec::new(), &mut settings);
    for setting in settings {
        let Some(value) = at(&wanted, &setting).filter(|value| Some(*value) != at(&applied, &setting)) else {
            continue;
        };
        let mut other = wanted.clone();
        replace(&mut other, &setting, Value::String("\u{fffd}".to_owned()));
        let same = match other {
            Value::Table(other) => match apply(&Config::default(), &other) {
                Ok(other) => Value::try_from(other)? == applied,
                Err(_) => false,
            },
            _ => false,
        };
        ensure!(
            !same,
            "{} has a value this version does not know: {value}",
            name(&setting)
        );
    }
    Ok(())
}

/// A key of a table, or the place in a list of tables.
#[derive(Clone, Copy)]
enum Step<'a> {
    Key(&'a str),
    Item(usize),
}

/// The paths to every value that is not itself made of settings.
fn collect_settings<'a>(value: &'a Value, path: &mut Vec<Step<'a>>, found: &mut Vec<Vec<Step<'a>>>) {
    match value {
        Value::Table(table) => {
            for (key, value) in table {
                path.push(Step::Key(key));
                collect_settings(value, path, found);
                path.pop();
            }
        }
        Value::Array(items) if items.iter().any(Value::is_table) => {
            for (index, value) in items.iter().enumerate() {
                path.push(Step::Item(index));
                collect_settings(value, path, found);
                path.pop();
            }
        }
        _ => found.push(path.clone()),
    }
}

fn at<'v>(document: &'v Value, path: &[Step<'_>]) -> Option<&'v Value> {
    path.iter().try_fold(document, |value, step| match step {
        Step::Key(key) => value.get(*key),
        Step::Item(index) => value.get(*index),
    })
}

fn replace(document: &mut Value, path: &[Step<'_>], with: Value) {
    let place = path.iter().try_fold(document, |value, step| match step {
        Step::Key(key) => value.get_mut(*key),
        Step::Item(index) => value.get_mut(*index),
    });
    if let Some(place) = place {
        *place = with;
    }
}

fn name(path: &[Step<'_>]) -> String {
    path.iter().fold(String::new(), |name, step| match step {
        Step::Key(key) if name.is_empty() => (*key).to_owned(),
        Step::Key(key) => format!("{name}.{key}"),
        Step::Item(index) => format!("{name}[{index}]"),
    })
}

fn find<'a>(table: &'a Table, key: &str) -> Option<&'a Value> {
    let key = match key {
        "language" => "display.language",
        "timezone" => "display.timezone",
        key => key,
    };
    let mut parts = key.split('.');
    let first = table.get(parts.next()?)?;
    parts.try_fold(first, |value, part| value.get(part))
}

#[cfg(test)]
#[path = "managed_tests.rs"]
mod tests;
