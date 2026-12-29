//! Named subagent definitions for `task`, `swarm spawn` and `swarm spawn_many`.
//!
//! A definition is a Markdown document whose frontmatter carries the parts of a
//! child session a caller would otherwise restate in every prompt: the tool
//! allow list, the model, the reasoning effort, the structured-result schema,
//! and a role prompt in the body. The vocabulary matches this repository's
//! spawn parameters (`tools`, `model`, `effort`, `output_schema`) rather than
//! another tool's key names, so a definition maps onto a spawn request without
//! translation.
//!
//! Discovery walks three tiers in precedence order: `<workspace>/.horon/agents/`,
//! horon-agent's own home (`~/.horon/agents/`), and the built-in definitions
//! compiled into [`bundled`]. The first tier carrying a name wins, so a project
//! definition shadows both user and bundled definitions of the same name, and a
//! user definition shadows a bundled one.
//!
//! A missing or empty directory is not an error: built-in roles remain
//! available everywhere. A file that cannot be parsed is skipped during
//! listing with a debug line, while a direct lookup for that file's name
//! surfaces [`AgentDefinitionError::Unreadable`] instead of silently falling
//! back to a lower-precedence tier.
//!
//! [`selection`] decides the model and effort a definition runs on, and
//! [`store`] creates, edits, renames, deletes and resets definitions.

use anyhow::Result;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

mod bundled;
mod notes;
pub mod selection;
pub mod store;

pub use notes::{CHILD_TOOLS, MEMORY_CHILD_TOOLS};

/// Project-level definition directory, relative to the workspace root.
const PROJECT_DIR: &str = ".horon/agents";
/// User-level definition directory, relative to horon-agent's home.
const HOME_DIR: &str = "agents";

/// The subagent that runs when a caller names none, names `task`, or names one
/// that does not exist.
pub const DEFAULT_AGENT: &str = "default";
/// The historical name of the role-less general worker, now an alias of
/// [`DEFAULT_AGENT`].
pub const TASK_ALIAS: &str = "task";

/// The name a lookup resolves: `task` is the default subagent.
pub fn canonical_name(name: &str) -> &str {
    let name = name.trim();
    if name == TASK_ALIAS { DEFAULT_AGENT } else { name }
}

/// Tier from which an [`AgentDefinition`] was loaded (`Project > User > Bundled`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentDefinitionSource {
    /// `<workspace>/.horon/agents/*.md`.
    Project,
    /// `<horon_home>/agents/*.md`.
    User,
    /// Built-in definition compiled into `horon-agent-base`.
    Bundled,
}

impl AgentDefinitionSource {
    /// Stable lowercase scope name reported by `horon agents` and `list_agent_defs`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::User => "user",
            Self::Bundled => "bundled",
        }
    }
}

/// One discovered agent definition.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentDefinition {
    /// Name the caller passes as `agent: "<name>"`.
    pub name: String,
    /// One-line summary shown by the discovery action.
    pub description: Option<String>,
    /// Tool allow list for the child session. `None` leaves the child's tool
    /// surface untouched.
    pub tools: Option<Vec<String>>,
    /// Model id, or a `role:<default|plan|aux|judge>` reference resolved
    /// through the active provider profile, for the child.
    pub model: Option<String>,
    /// Reasoning effort for the child.
    pub effort: Option<String>,
    /// JSON Schema the child's structured result must satisfy.
    pub output_schema: Option<serde_json::Value>,
    /// The other header lines, kept as written. `disallowedTools` is read by
    /// [`AgentDefinition::without`]; [`AgentDefinition::notes`] tells the rest.
    pub unread: BTreeMap<String, serde_yaml::Value>,
    /// The Markdown body, used as the child's role prompt.
    pub prompt: String,
    /// Precedence tier this definition came from.
    pub source: AgentDefinitionSource,
    /// File the definition was read from, or `<bundled>/<name>.md` for built-in roles.
    pub path: PathBuf,
}

impl AgentDefinition {
    pub(super) fn from_parts(
        name: String,
        frontmatter: DefinitionFrontmatter,
        prompt: String,
        source: AgentDefinitionSource,
        path: PathBuf,
    ) -> Self {
        Self {
            name,
            description: clean(frontmatter.description),
            tools: frontmatter
                .tools
                .map(ToolList::into_tools)
                .filter(|tools| !tools.is_empty() && !names_every_tool(tools)),
            model: clean(frontmatter.model),
            effort: clean(frontmatter.effort),
            output_schema: frontmatter.output_schema,
            unread: frontmatter.unread,
            prompt,
            source,
            path,
        }
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct DefinitionFrontmatter {
    pub(super) name: String,
    #[serde(default)]
    pub(super) description: Option<String>,
    #[serde(default)]
    pub(super) tools: Option<ToolList>,
    #[serde(default)]
    pub(super) model: Option<String>,
    #[serde(default)]
    pub(super) effort: Option<String>,
    #[serde(default)]
    pub(super) output_schema: Option<serde_json::Value>,
    #[serde(flatten)]
    unread: BTreeMap<String, serde_yaml::Value>,
}

/// A `tools:` entry, written as a YAML sequence or a comma-delimited string.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(super) enum ToolList {
    CommaDelimited(String),
    Sequence(Vec<String>),
}

/// `tools: *` and `tools: all` say what leaving the line out says.
fn names_every_tool(tools: &[String]) -> bool {
    tools.iter().any(|tool| {
        ["*", "all", "all tools"]
            .iter()
            .any(|every| tool.eq_ignore_ascii_case(every))
    })
}

impl ToolList {
    fn into_tools(self) -> Vec<String> {
        let raw = match self {
            Self::CommaDelimited(tools) => tools.split(',').map(str::to_string).collect(),
            Self::Sequence(tools) => tools,
        };
        raw.into_iter()
            .map(|tool| tool.trim().to_string())
            .filter(|tool| !tool.is_empty())
            .collect()
    }
}

/// A definition lookup failure, phrased for the model that caused it.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentDefinitionError {
    /// No definition carries the requested name.
    Unknown { name: String, known: Vec<String> },
    /// A file for the requested name exists but could not be read or parsed.
    Unreadable { name: String, reason: String },
}

impl std::fmt::Display for AgentDefinitionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unknown { name, known } if known.is_empty() => write!(
                formatter,
                "Unknown agent '{name}': no agent definitions exist. \
                 Add a .md file under .horon/agents/ or {}.",
                crate::storage::home_file("agents/")
            ),
            Self::Unknown { name, known } => write!(
                formatter,
                "Unknown agent '{name}'. Known agents: {}. \
                 Add custom .md files under .horon/agents/ or {}.",
                known.join(", "),
                crate::storage::home_file("agents/")
            ),
            Self::Unreadable { name, reason } => {
                write!(formatter, "Agent definition '{name}' could not be read: {reason}")
            }
        }
    }
}

impl std::error::Error for AgentDefinitionError {}

/// Every definition visible from `working_dir`, ordered by name.
///
/// Precedence is `project > user > bundled`. Files whose frontmatter does not
/// parse are skipped here: discovery lists what the caller can actually spawn.
pub fn discover(working_dir: Option<&Path>) -> Vec<AgentDefinition> {
    let root = project_root(working_dir);
    discover_dirs(search_dirs(working_dir), root.as_deref())
}

/// Discover definitions from explicitly selected roots (`project > user > bundled`).
pub fn discover_from_roots(project: Option<&Path>, home: &Path) -> Vec<AgentDefinition> {
    discover_dirs(root_dirs(project, home), project)
}

fn discover_dirs(
    directories: impl IntoIterator<Item = (AgentDefinitionSource, PathBuf)>,
    working_dir: Option<&Path>,
) -> Vec<AgentDefinition> {
    let mut by_name: BTreeMap<String, AgentDefinition> = BTreeMap::new();
    for (source, directory) in directories {
        for definition in read_dir(&directory, source, working_dir) {
            by_name.entry(definition.name.clone()).or_insert(definition);
        }
    }
    for definition in bundled::definitions() {
        by_name.entry(definition.name.clone()).or_insert(definition);
    }
    by_name.into_values().collect()
}

/// Resolve exactly one definition by name, reporting the known names on a miss.
///
/// The lookup is exact: a definition is a role the caller asked for, not a
/// fuzzy suggestion. If a `<name>.md` file exists in a higher-precedence
/// directory and fails to parse, [`AgentDefinitionError::Unreadable`] is
/// returned rather than silently falling back to a lower tier.
pub fn resolve(name: &str, working_dir: Option<&Path>) -> Result<AgentDefinition, AgentDefinitionError> {
    let root = project_root(working_dir);
    resolve_in(name, search_dirs(working_dir), root.as_deref())
}

/// The definition a subagent runs as when its caller named no usable role.
///
/// This lookup happens without the model asking for it, so a project's
/// `.horon/agents/default.md` counts only in a trusted workspace; otherwise the
/// user's `default` or the built-in one runs, and an untrusted project file,
/// readable or not, is never opened.
pub fn resolve_fallback(working_dir: Option<&Path>) -> Result<AgentDefinition, AgentDefinitionError> {
    let mut dirs = Vec::new();
    let trusted = trusted_project_root(working_dir);
    if let Some(root) = trusted.as_ref() {
        dirs.push((AgentDefinitionSource::Project, root.join(PROJECT_DIR)));
    }
    if let Ok(home) = crate::storage::horon_agent_dir() {
        dirs.push((AgentDefinitionSource::User, home.join(HOME_DIR)));
    }
    resolve_in(DEFAULT_AGENT, dirs, trusted.as_deref().or(working_dir))
}

/// The workspace root whose project definitions may be used without a caller
/// naming them, or listed to a model: it must hold `.horon/agents` and be
/// trusted. The trust check runs only when that directory exists.
pub fn trusted_project_root(working_dir: Option<&Path>) -> Option<PathBuf> {
    let root = project_root(working_dir)?;
    if !root.join(PROJECT_DIR).is_dir() {
        return None;
    }
    let root = root.canonicalize().unwrap_or(root);
    crate::workspace_trust::allows_shell_hooks(&root).then_some(root)
}

fn root_dirs(project: Option<&Path>, home: &Path) -> Vec<(AgentDefinitionSource, PathBuf)> {
    project
        .map(|root| (AgentDefinitionSource::Project, root.join(PROJECT_DIR)))
        .into_iter()
        .chain([(AgentDefinitionSource::User, home.join(HOME_DIR))])
        .collect()
}

fn resolve_in(
    name: &str,
    dirs: Vec<(AgentDefinitionSource, PathBuf)>,
    working_dir: Option<&Path>,
) -> Result<AgentDefinition, AgentDefinitionError> {
    let name = canonical_name(name);
    let mut known = Vec::new();
    for (source, directory) in dirs {
        for definition in read_dir(&directory, source, working_dir) {
            if definition.name == name {
                return Ok(definition);
            }
            known.push(definition.name);
        }
        let candidate = directory.join(format!("{name}.md"));
        if std::fs::metadata(&candidate).is_ok_and(|meta| !meta.is_dir())
            && let Err(error) = parse_definition(&candidate, source, working_dir)
        {
            return Err(AgentDefinitionError::Unreadable {
                name: name.to_string(),
                reason: error.to_string(),
            });
        }
    }
    for definition in bundled::definitions() {
        if definition.name == name {
            return Ok(definition);
        }
        known.push(definition.name);
    }
    known.sort();
    known.dedup();
    Err(AgentDefinitionError::Unknown {
        name: name.to_string(),
        known,
    })
}

fn project_root(working_dir: Option<&Path>) -> Option<PathBuf> {
    working_dir
        .map(Path::to_path_buf)
        .or_else(|| match std::env::current_dir() {
            Ok(directory) => Some(directory),
            Err(error) => {
                crate::logging::debug(&format!(
                    "Agent definitions: the working directory is unavailable: {error}"
                ));
                None
            }
        })
}

fn search_dirs(working_dir: Option<&Path>) -> Vec<(AgentDefinitionSource, PathBuf)> {
    let mut dirs = Vec::new();
    if let Some(root) = project_root(working_dir) {
        dirs.push((AgentDefinitionSource::Project, root.join(PROJECT_DIR)));
    }
    if let Ok(home) = crate::storage::horon_agent_dir() {
        dirs.push((AgentDefinitionSource::User, home.join(HOME_DIR)));
    }
    dirs
}

fn read_dir(directory: &Path, source: AgentDefinitionSource, working_dir: Option<&Path>) -> Vec<AgentDefinition> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => {
            crate::logging::debug(&format!(
                "Agent definitions: {} could not be read: {error}",
                directory.display()
            ));
            return Vec::new();
        }
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|entry| match entry {
            Ok(entry) => Some(entry),
            Err(error) => {
                crate::logging::debug(&format!(
                    "Agent definitions: {} has an unreadable entry: {error}",
                    directory.display()
                ));
                None
            }
        })
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("md"))
        .collect();
    // A directory listing has no order, so sort for a deterministic shadowing
    // result and a stable discovery listing.
    paths.sort();
    paths
        .iter()
        .filter_map(|path| {
            let parsed = parse_definition(path, source, working_dir);
            crate::unusable_files::note(crate::unusable_files::Kind::Agent, path, &parsed);
            match parsed {
                Ok(definition) => Some(definition),
                Err(error) => {
                    crate::logging::debug(&format!("Agent definitions: {} is not usable: {error}", path.display()));
                    None
                }
            }
        })
        .collect()
}

fn parse_definition(path: &Path, source: AgentDefinitionSource, working_dir: Option<&Path>) -> Result<AgentDefinition> {
    match crate::restricted_paths::check_context_file(path, working_dir) {
        crate::restricted_paths::ContextFileCheck::Allowed => {}
        crate::restricted_paths::ContextFileCheck::Missing => {
            anyhow::bail!("file not found: {}", path.display());
        }
        crate::restricted_paths::ContextFileCheck::NotRegularFile => {
            anyhow::bail!("{} is not a regular file", path.display());
        }
        crate::restricted_paths::ContextFileCheck::Restricted(pattern) => {
            anyhow::bail!("{} matches [tools] restricted_paths ({pattern})", path.display());
        }
    }
    let content = std::fs::read_to_string(path)?;
    let (frontmatter, body) = parse_text(&content)?;
    let name = frontmatter.name.trim().to_string();
    if name.is_empty() {
        anyhow::bail!("name must not be blank");
    }
    Ok(AgentDefinition::from_parts(
        name,
        frontmatter,
        body,
        source,
        path.to_path_buf(),
    ))
}

fn clean(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub(super) fn parse_text(content: &str) -> Result<(DefinitionFrontmatter, String)> {
    let content = content.trim_start_matches('\u{feff}').trim();
    let rest = content
        .strip_prefix("---")
        .ok_or_else(|| anyhow::anyhow!("missing YAML frontmatter"))?;
    let end = rest
        .find("\n---")
        .ok_or_else(|| anyhow::anyhow!("unclosed YAML frontmatter"))?;
    let frontmatter: DefinitionFrontmatter = crate::markdown_header::read(&rest[..end])?;
    Ok((frontmatter, rest[end + 4..].trim().to_string()))
}

/// Put a definition's role prompt in front of the caller's task message.
///
/// The prompt rides in the first user message rather than the system prompt
/// because a spawned session is created before its first turn; the separator
/// makes the boundary between the role and the task explicit.
pub fn compose_initial_message(prompt: &str, message: Option<String>) -> Option<String> {
    let role = prompt.trim();
    let message = message
        .map(|message| message.trim().to_string())
        .filter(|message| !message.is_empty());
    match (role.is_empty(), message) {
        (true, message) => message,
        (false, None) => Some(role.to_string()),
        (false, Some(message)) => Some(format!("{role}\n\n---\n\n{message}")),
    }
}

#[cfg(test)]
#[path = "agent_defs_tests.rs"]
mod agent_defs_tests;
