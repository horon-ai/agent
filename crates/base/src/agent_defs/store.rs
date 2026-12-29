//! Create, edit, rename, delete and reset subagent definitions, and set their
//! model and effort.
//!
//! The CLI (`horon agents`) and the `/subagents` runtime command both call
//! these functions, so the rules live in one place:
//!
//! - A new name matches `^[a-z0-9][a-z0-9_-]{0,47}$` and is neither reserved
//!   (`task`, `all`, `inherit`) nor a built-in. Existing names that predate the
//!   rule stay editable, deletable and settable.
//! - Editing a built-in writes a full copy to the user (or project) directory,
//!   which shadows the built-in; `reset` removes that copy again. A built-in can
//!   be neither deleted nor renamed.
//! - Editing, renaming and deleting act on the file the visible definition was
//!   read from, whichever tier that is.
//! - Deleting, renaming and resetting carry the `[subagents.<name>]` table along,
//!   so a later definition with an old name never inherits stale settings.
//!
//! Files are written whole through a temporary file and a rename.

use super::{AgentDefinition, AgentDefinitionSource, HOME_DIR, PROJECT_DIR, bundled, discover_from_roots};
use crate::config::{Config, SUBAGENT_INHERIT, SubagentSettings, is_subagent_effort};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Names a definition may not take: `task` aliases `default`, `all` addresses
/// every subagent in `set`, and `inherit` is a setting value.
pub const RESERVED_NAMES: &[&str] = &["task", "all", "inherit"];

const MAX_NAME_LEN: usize = 48;
const MAX_DESCRIPTION_CHARS: usize = 1000;
const MAX_MODEL_CHARS: usize = 200;

/// The two directories a definition can be written to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// `<horon home>/agents`.
    User,
    /// `<workspace>/.horon/agents`.
    Project,
}

/// Where definitions are read and written.
#[derive(Debug, Clone)]
pub struct Roots {
    /// Workspace root whose `.horon/agents` is visible, or `None` to hide the
    /// project tier.
    pub project: Option<PathBuf>,
    /// horon home; definitions live in `<home>/agents`.
    pub home: PathBuf,
}

impl Roots {
    fn dir(&self, scope: Scope) -> Result<PathBuf> {
        match scope {
            Scope::User => Ok(self.home.join(HOME_DIR)),
            Scope::Project => self
                .project
                .as_ref()
                .map(|root| root.join(PROJECT_DIR))
                .context("No trusted workspace: project definitions are unavailable here"),
        }
    }

    /// Every definition visible from these roots (`project > user > bundled`).
    pub fn discover(&self) -> Vec<AgentDefinition> {
        discover_from_roots(self.project.as_deref(), &self.home)
    }

    fn find(&self, name: &str) -> Result<AgentDefinition> {
        let name = name.trim();
        let definitions = self.discover();
        if let Some(definition) = definitions.iter().find(|definition| definition.name == name) {
            return Ok(definition.clone());
        }
        let known: Vec<_> = definitions.into_iter().map(|definition| definition.name).collect();
        bail!("Unknown subagent '{name}'. Known subagents: {}", known.join(", "))
    }
}

/// A definition to create.
#[derive(Debug, Clone, Default)]
pub struct Draft {
    pub name: String,
    pub description: String,
    pub prompt: String,
    /// `None` gives the subagent every tool a child may use.
    pub tools: Option<Vec<String>>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// Changes to an existing definition. `None` keeps a field; for the optional
/// fields `Some(None)` removes the value (for `tools`: no restriction).
#[derive(Debug, Clone, Default)]
pub struct Changes {
    pub description: Option<String>,
    pub prompt: Option<String>,
    pub tools: Option<Option<Vec<String>>>,
    pub model: Option<Option<String>>,
    pub effort: Option<Option<String>>,
}

/// One field of a model or effort setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setting {
    /// Leave the stored value as it is.
    Keep,
    /// Remove the stored value so the next layer decides.
    Clear,
    /// Store this value (a model, a `role:<name>`, an effort level or `inherit`).
    Set(String),
}

/// Whether `name` is one of the definitions compiled into the binary.
pub fn is_builtin(name: &str) -> bool {
    bundled::names().iter().any(|builtin| builtin == name)
}

/// Check a name for a new definition (`create`, or the target of `rename`).
pub fn validate_new_name(name: &str) -> Result<()> {
    ensure!(
        !RESERVED_NAMES.contains(&name),
        "'{name}' is reserved; choose another subagent name"
    );
    ensure!(
        !is_builtin(name),
        "'{name}' is a built-in subagent; change it with `edit` and restore it with `reset`"
    );
    let mut chars = name.chars();
    let valid = name.len() <= MAX_NAME_LEN
        && chars
            .next()
            .is_some_and(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
        && chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '-' | '_'));
    ensure!(
        valid,
        "Invalid subagent name '{name}': use 1-{MAX_NAME_LEN} lowercase letters, digits, '-' or '_', starting with a letter or digit"
    );
    Ok(())
}

/// Check a model value: a model id, `role:<default|plan|aux|judge>` or `inherit`.
pub fn validate_model(value: &str) -> Result<()> {
    let value = value.trim();
    ensure!(!value.is_empty(), "A model value must not be blank");
    ensure!(
        value.chars().count() <= MAX_MODEL_CHARS && !value.chars().any(|ch| ch.is_whitespace() || ch.is_control()),
        "Invalid model '{value}': a model id has no spaces and at most {MAX_MODEL_CHARS} characters"
    );
    if let Some(role) = value.strip_prefix("role:") {
        ensure!(
            matches!(role, "default" | "plan" | "aux" | "judge"),
            "Unknown role '{role}': use role:default, role:plan, role:aux or role:judge"
        );
    }
    Ok(())
}

/// Check an effort value: a level from `none` to `max`, or `inherit`.
pub fn validate_effort(value: &str) -> Result<()> {
    let value = value.trim();
    ensure!(
        value == SUBAGENT_INHERIT || is_subagent_effort(value),
        "Invalid effort '{value}': use none, minimal, low, medium, high, xhigh, max or inherit"
    );
    Ok(())
}

fn validate_tools(tools: &[String]) -> Result<()> {
    ensure!(
        !tools.is_empty(),
        "A tool list needs at least one tool; use `all` for every tool a subagent may use"
    );
    for tool in tools {
        ensure!(
            !tool.is_empty()
                && tool
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | ':')),
            "Invalid tool name '{tool}'"
        );
    }
    Ok(())
}

fn validate_description(description: &str) -> Result<()> {
    ensure!(!description.trim().is_empty(), "A subagent needs a description");
    ensure!(
        description.chars().count() <= MAX_DESCRIPTION_CHARS,
        "A description has at most {MAX_DESCRIPTION_CHARS} characters"
    );
    Ok(())
}

fn validate_optional(model: Option<&str>, effort: Option<&str>, tools: Option<&[String]>) -> Result<()> {
    if let Some(model) = model {
        validate_model(model)?;
    }
    if let Some(effort) = effort {
        validate_effort(effort)?;
    }
    if let Some(tools) = tools {
        validate_tools(tools)?;
    }
    Ok(())
}

/// Write a new definition and return its file.
pub fn create(roots: &Roots, scope: Scope, draft: Draft) -> Result<PathBuf> {
    let name = draft.name.trim().to_string();
    validate_new_name(&name)?;
    validate_description(&draft.description)?;
    ensure!(!draft.prompt.trim().is_empty(), "A subagent needs a prompt");
    validate_optional(draft.model.as_deref(), draft.effort.as_deref(), draft.tools.as_deref())?;
    if let Some(existing) = roots.discover().into_iter().find(|definition| definition.name == name) {
        bail!(
            "Subagent '{name}' already exists at {}; use `edit` to change it",
            existing.path.display()
        );
    }
    let path = roots.dir(scope)?.join(format!("{name}.md"));
    ensure!(!path.exists(), "{} already exists", path.display());
    write_definition(
        &path,
        &Fields {
            name: &name,
            description: Some(draft.description.trim()),
            tools: draft.tools.as_deref(),
            model: draft.model.as_deref().map(str::trim),
            effort: draft.effort.as_deref().map(str::trim),
            output_schema: None,
            unread: None,
        },
        draft.prompt.trim(),
    )?;
    Ok(path)
}

/// Change a definition in place, or shadow a built-in in `builtin_scope`.
pub fn edit(roots: &Roots, name: &str, builtin_scope: Scope, changes: Changes) -> Result<PathBuf> {
    let definition = roots.find(name)?;
    let description = changes
        .description
        .as_deref()
        .map(str::trim)
        .or(definition.description.as_deref());
    if let Some(description) = changes.description.as_deref() {
        validate_description(description)?;
    }
    let tools = match &changes.tools {
        Some(tools) => tools.as_deref(),
        None => definition.tools.as_deref(),
    };
    let model = match &changes.model {
        Some(model) => model.as_deref().map(str::trim),
        None => definition.model.as_deref(),
    };
    let effort = match &changes.effort {
        Some(effort) => effort.as_deref().map(str::trim),
        None => definition.effort.as_deref(),
    };
    // Only the fields this edit changes are checked, so an older definition with
    // a value outside today's rules can still have its other fields edited.
    validate_optional(
        changes.model.as_ref().and(model),
        changes.effort.as_ref().and(effort),
        changes.tools.as_ref().and(tools),
    )?;
    let prompt = changes.prompt.as_deref().unwrap_or(&definition.prompt).trim();
    ensure!(!prompt.is_empty(), "A subagent needs a prompt");
    let path = match definition.source {
        AgentDefinitionSource::Bundled => {
            let path = roots.dir(builtin_scope)?.join(format!("{}.md", definition.name));
            // Discovery skips a file it cannot read, so a broken copy (or a file
            // defining another name) can sit where the new copy would go.
            ensure!(
                !path.exists(),
                "{} exists but is not a readable '{}' definition; fix or remove it first (`reset` removes a broken copy)",
                path.display(),
                definition.name
            );
            path
        }
        AgentDefinitionSource::User | AgentDefinitionSource::Project => definition.path.clone(),
    };
    write_definition(
        &path,
        &Fields {
            name: &definition.name,
            description,
            tools,
            model,
            effort,
            output_schema: definition.output_schema.as_ref(),
            unread: Some(&definition.unread),
        },
        prompt,
    )?;
    Ok(path)
}

/// Rename a custom definition, moving its file and its `[subagents.<name>]` table.
pub fn rename(roots: &Roots, old: &str, new: &str) -> Result<PathBuf> {
    let new = new.trim();
    let definition = roots.find(old)?;
    ensure!(
        !is_builtin(&definition.name),
        "'{}' is a built-in subagent and cannot be renamed",
        definition.name
    );
    validate_new_name(new)?;
    ensure!(
        roots.discover().iter().all(|existing| existing.name != new),
        "Subagent '{new}' already exists"
    );
    let directory = definition
        .path
        .parent()
        .context("The definition file has no directory")?;
    let path = directory.join(format!("{new}.md"));
    ensure!(!path.exists(), "{} already exists", path.display());
    // Read the settings file before touching any definition, so a config that
    // does not parse stops the rename instead of leaving it half done.
    Config::load_strict()?;
    write_definition(
        &path,
        &Fields {
            name: new,
            description: definition.description.as_deref(),
            tools: definition.tools.as_deref(),
            model: definition.model.as_deref(),
            effort: definition.effort.as_deref(),
            output_schema: definition.output_schema.as_ref(),
            unread: Some(&definition.unread),
        },
        &definition.prompt,
    )?;
    std::fs::remove_file(&definition.path)
        .with_context(|| format!("Could not remove {}", definition.path.display()))?;
    Config::rename_subagent_setting(&definition.name, new)?;
    Ok(path)
}

/// Delete a custom definition and its `[subagents.<name>]` table.
pub fn delete(roots: &Roots, name: &str) -> Result<PathBuf> {
    let definition = roots.find(name)?;
    ensure!(
        !is_builtin(&definition.name),
        "'{}' is a built-in subagent and cannot be deleted; use `reset` to restore its built-in definition",
        definition.name
    );
    Config::load_strict()?;
    std::fs::remove_file(&definition.path)
        .with_context(|| format!("Could not remove {}", definition.path.display()))?;
    Config::set_subagent_setting(&definition.name, None, None)?;
    Ok(definition.path)
}

/// Restore a built-in: remove the user copy that shadows it (and the project
/// copy when `include_project` is set) and its `[subagents.<name>]` table.
/// Returns the files removed.
pub fn reset(roots: &Roots, name: &str, include_project: bool) -> Result<Vec<PathBuf>> {
    let name = name.trim();
    ensure!(
        is_builtin(name),
        "'{name}' is not a built-in subagent; use `delete` to remove a custom subagent"
    );
    let mut scopes = vec![(AgentDefinitionSource::User, roots.dir(Scope::User)?)];
    if include_project {
        scopes.push((AgentDefinitionSource::Project, roots.dir(Scope::Project)?));
    }
    Config::load_strict()?;
    let mut removed = Vec::new();
    for (source, directory) in scopes {
        for definition in super::read_dir(&directory, source, roots.project.as_deref()) {
            if definition.name == name {
                std::fs::remove_file(&definition.path)
                    .with_context(|| format!("Could not remove {}", definition.path.display()))?;
                removed.push(definition.path);
            }
        }
        // A copy that no longer parses still shadows the built-in on lookup;
        // `<name>.md` that defines nothing readable is removed with the rest.
        let named = directory.join(format!("{name}.md"));
        if named.is_file() && super::parse_definition(&named, source, roots.project.as_deref()).is_err() {
            std::fs::remove_file(&named).with_context(|| format!("Could not remove {}", named.display()))?;
            removed.push(named);
        }
    }
    Config::set_subagent_setting(name, None, None)?;
    Ok(removed)
}

/// Change the model and effort of one subagent (`[subagents.<name>]`), or of
/// every subagent when `target` is `all` (`[agents] task_model/task_effort`).
pub fn set(roots: &Roots, target: &str, model: Setting, effort: Setting) -> Result<()> {
    if let Setting::Set(value) = &model {
        validate_model(value)?;
    }
    if let Setting::Set(value) = &effort {
        validate_effort(value)?;
    }
    let config = Config::load_strict()?;
    if target.trim() == "all" {
        let model = apply(model, config.agents.task_model.clone());
        let effort = apply(effort, config.agents.task_effort.clone());
        return Config::set_task_defaults(model.as_deref(), effort.as_deref());
    }
    let definition = roots.find(target)?;
    let (old_model, old_effort) = match config.subagents.get(&definition.name) {
        Some(SubagentSettings { model, effort }) => (model.clone(), effort.clone()),
        None => (None, None),
    };
    let model = apply(model, old_model);
    let effort = apply(effort, old_effort);
    Config::set_subagent_setting(&definition.name, model.as_deref(), effort.as_deref())
}

fn apply(setting: Setting, current: Option<String>) -> Option<String> {
    match setting {
        Setting::Keep => current,
        Setting::Clear => None,
        Setting::Set(value) => Some(value.trim().to_string()),
    }
}

#[derive(Serialize)]
struct Fields<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_schema: Option<&'a serde_json::Value>,
    /// What another program put in the header stays there.
    #[serde(flatten)]
    unread: Option<&'a BTreeMap<String, serde_yaml::Value>>,
}

fn write_definition(path: &Path, fields: &Fields<'_>, prompt: &str) -> Result<()> {
    let directory = path.parent().context("A definition path has no directory")?;
    std::fs::create_dir_all(directory).with_context(|| format!("Could not create {}", directory.display()))?;
    let mut frontmatter = serde_yaml::to_string(fields)?;
    if !frontmatter.ends_with('\n') {
        frontmatter.push('\n');
    }
    let text = format!("---\n{frontmatter}---\n\n{}\n", prompt.trim());
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    std::io::Write::write_all(&mut temporary, text.as_bytes())?;
    // A replaced file keeps its permissions; the temporary file starts private.
    if let Ok(existing) = std::fs::metadata(path) {
        temporary.as_file().set_permissions(existing.permissions())?;
    }
    temporary
        .persist(path)
        .with_context(|| format!("Could not write {}", path.display()))?;
    Ok(())
}
