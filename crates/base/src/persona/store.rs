//! Where personas live and how they are read and written.
//!
//! A selector is `horon` (built in), `<id>` (the global store,
//! `$HORON_HOME/personas/<id>.toml`) or `project:<id>` (the working
//! directory's `.horon/personas/<id>.toml`). The two stores never shadow each
//! other: a project file is used only when a selector names `project:`.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

use super::schema::PersonaFile;
use super::validate::{SelectorError, issues, validate_id};

/// The id of the built-in persona.
pub const BUILTIN_ID: &str = "horon";
const PROJECT_PREFIX: &str = "project:";

/// Which store a persona comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    BuiltIn,
    Global,
    Project,
}

impl Scope {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BuiltIn => "built-in",
            Self::Global => "global",
            Self::Project => "project",
        }
    }
}

/// A parsed persona selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selector {
    scope: Scope,
    id: String,
}

impl Selector {
    /// Parse `horon`, `<id>` or `project:<id>`.
    pub fn parse(raw: &str) -> Result<Self, SelectorError> {
        let raw = raw.trim();
        if let Some(id) = raw.strip_prefix(PROJECT_PREFIX) {
            validate_id(id)?;
            if id == BUILTIN_ID {
                return Err(SelectorError::ReservedProjectId);
            }
            return Ok(Self {
                scope: Scope::Project,
                id: id.to_string(),
            });
        }
        validate_id(raw)?;
        let scope = if raw == BUILTIN_ID {
            Scope::BuiltIn
        } else {
            Scope::Global
        };
        Ok(Self {
            scope,
            id: raw.to_string(),
        })
    }

    pub fn builtin() -> Self {
        Self {
            scope: Scope::BuiltIn,
            id: BUILTIN_ID.to_string(),
        }
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn is_builtin(&self) -> bool {
        self.scope == Scope::BuiltIn
    }

    pub fn is_project(&self) -> bool {
        self.scope == Scope::Project
    }

    /// The file this selector names. `None` for the built-in persona.
    pub fn path(&self, working_dir: Option<&Path>) -> Result<Option<PathBuf>> {
        let dir = match self.scope {
            Scope::BuiltIn => return Ok(None),
            Scope::Global => global_dir()?,
            Scope::Project => project_dir(working_dir)?,
        };
        Ok(Some(dir.join(format!("{}.toml", self.id))))
    }
}

impl std::fmt::Display for Selector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.scope == Scope::Project {
            write!(f, "{PROJECT_PREFIX}{}", self.id)
        } else {
            f.write_str(&self.id)
        }
    }
}

/// `$HORON_HOME/personas`.
pub fn global_dir() -> Result<PathBuf> {
    Ok(crate::storage::horon_agent_dir()?.join("personas"))
}

/// `<working_dir>/.horon/personas`.
pub fn project_dir(working_dir: Option<&Path>) -> Result<PathBuf> {
    let dir = working_dir.ok_or_else(|| anyhow!("project personas need a working directory"))?;
    Ok(dir.join(".horon").join("personas"))
}

fn required_path(selector: &Selector, working_dir: Option<&Path>) -> Result<PathBuf> {
    selector
        .path(working_dir)?
        .ok_or_else(|| anyhow!("`{BUILTIN_ID}` is built in and has no file"))
}

/// Read a persona file only if it is a regular file outside `[tools] restricted_paths`.
fn read_persona_file(selector: &Selector, path: &Path, working_dir: Option<&Path>) -> Result<String> {
    match crate::restricted_paths::check_context_file(path, working_dir) {
        crate::restricted_paths::ContextFileCheck::Allowed => {}
        crate::restricted_paths::ContextFileCheck::Missing => {
            bail!("persona `{selector}` not found at {}", path.display());
        }
        crate::restricted_paths::ContextFileCheck::NotRegularFile => {
            bail!("persona `{selector}` at {} is not a regular file", path.display());
        }
        crate::restricted_paths::ContextFileCheck::Restricted(pattern) => {
            bail!(
                "persona `{selector}` at {} matches [tools] restricted_paths ({pattern})",
                path.display()
            );
        }
    }
    std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))
}

/// Read and validate the persona a selector names.
pub fn load(selector: &Selector, working_dir: Option<&Path>) -> Result<PersonaFile> {
    let path = required_path(selector, working_dir)?;
    horon_agent_perf_counters::record_prompt_source_read();
    let text = read_persona_file(selector, &path, working_dir)?;
    parse(&text).with_context(|| format!("persona `{selector}` ({})", path.display()))
}

/// Parse and validate persona TOML.
pub fn parse(text: &str) -> Result<PersonaFile> {
    let persona: PersonaFile = toml::from_str(text).map_err(|error| anyhow!("{}", one_line_error(text, &error)))?;
    let problems = issues(&persona);
    if !problems.is_empty() {
        bail!(
            "{}",
            problems.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")
        );
    }
    Ok(persona)
}

/// A TOML error on one line: the offending source line, then the message.
fn one_line_error(text: &str, error: &toml::de::Error) -> String {
    let Some(span) = error.span() else {
        return error.message().to_string();
    };
    let start = text.floor_char_boundary(span.start.min(text.len()));
    let line_number = text[..start].matches('\n').count() + 1;
    let line = text.lines().nth(line_number - 1).unwrap_or("").trim();
    format!("line {line_number} (`{line}`): {}", error.message())
}

/// One row of `list`.
#[derive(Debug, Clone)]
pub struct Entry {
    pub selector: Selector,
    pub name: Option<String>,
    pub description: Option<String>,
    pub error: Option<String>,
}

/// The built-in persona first, then the global store, then the project store,
/// each sorted by id. A file that does not load is listed with its error.
pub fn list(working_dir: Option<&Path>) -> Vec<Entry> {
    let mut entries = vec![Entry {
        selector: Selector::builtin(),
        name: Some("Horon".to_string()),
        description: Some("Built-in default persona".to_string()),
        error: None,
    }];
    // A store that does not exist yet (or cannot be read) lists nothing.
    let mut scan = |scope: Scope, dir: Result<PathBuf>| {
        let Ok(dir) = dir else { return };
        let Ok(read) = std::fs::read_dir(&dir) else { return };
        let mut ids: Vec<String> = read
            .flatten()
            .filter_map(|entry| {
                let Ok(name) = entry.file_name().into_string() else {
                    return None;
                };
                let id = name.strip_suffix(".toml")?;
                (validate_id(id).is_ok() && id != BUILTIN_ID).then(|| id.to_string())
            })
            .collect();
        ids.sort();
        for id in ids {
            let selector = Selector { scope, id };
            match load(&selector, working_dir) {
                Ok(persona) => entries.push(Entry {
                    selector,
                    name: Some(persona.name),
                    description: persona.description,
                    error: None,
                }),
                Err(error) => entries.push(Entry {
                    selector,
                    name: None,
                    description: None,
                    error: Some(format!("{error:#}")),
                }),
            }
        }
    };
    scan(Scope::Global, global_dir());
    if working_dir.is_some() {
        scan(Scope::Project, project_dir(working_dir));
    }
    entries
}

/// Write a new persona file from the commented template, or as a copy of
/// `from`. Refuses the built-in id and an existing file.
pub fn create(selector: &Selector, from: Option<&Selector>, working_dir: Option<&Path>) -> Result<PathBuf> {
    if selector.is_builtin() {
        bail!("`{BUILTIN_ID}` is the built-in persona and cannot be created");
    }
    let path = required_path(selector, working_dir)?;
    if path.exists() {
        bail!("persona `{selector}` already exists at {}", path.display());
    }
    let text = match from {
        None => {
            let text = template(&default_name(selector.id()));
            parse(&text).context("the persona template")?;
            text
        }
        Some(source) if source.is_builtin() => template("Horon"),
        Some(source) => {
            let source_path = required_path(source, working_dir)?;
            let text = read_persona_file(source, &source_path, working_dir)?;
            parse(&text).with_context(|| format!("persona `{source}`"))?;
            text
        }
    };
    write_atomic(&path, &text)?;
    Ok(path)
}

/// Set one field. List keys take comma-separated values; an empty value
/// removes the key. The edited file must still validate before it is written,
/// and comments survive.
pub fn set(selector: &Selector, key: &str, value: &str, working_dir: Option<&Path>) -> Result<PathBuf> {
    if selector.is_builtin() {
        bail!("`{BUILTIN_ID}` is the built-in persona and cannot be edited; create one with `persona new`");
    }
    let path = required_path(selector, working_dir)?;
    let text = read_persona_file(selector, &path, working_dir)?;
    let mut document: toml_edit::Document = text
        .parse()
        .map_err(|error| anyhow!("persona `{selector}` is not valid TOML: {error}"))?;
    let (table, field, kind) = settable(key)?;
    let value = value.trim();
    let target: &mut dyn toml_edit::TableLike = match table {
        Some(table) => {
            if !document.contains_key(table) {
                document[table] = toml_edit::table();
            }
            document[table]
                .as_table_like_mut()
                .ok_or_else(|| anyhow!("`{table}` in persona `{selector}` is not a table"))?
        }
        None => document.as_table_mut(),
    };
    if value.is_empty() {
        if key == "name" {
            bail!("name: the name is required");
        }
        target.remove(field);
    } else {
        let mut new_value: toml_edit::Value = match kind {
            FieldKind::Text => value.into(),
            FieldKind::List => {
                let mut array = toml_edit::Array::new();
                for item in value.split(',').map(str::trim).filter(|item| !item.is_empty()) {
                    array.push(item);
                }
                array.into()
            }
        };
        // Replace the value in place, so the key keeps the comment lines above
        // it and the value keeps a same-line comment such as `# formal, ...`.
        match target.get_mut(field) {
            Some(item) => {
                if let Some(old) = item.as_value() {
                    *new_value.decor_mut() = old.decor().clone();
                }
                *item = toml_edit::Item::Value(new_value);
            }
            None => {
                target.insert(field, toml_edit::Item::Value(new_value));
            }
        }
    }
    let edited = document.to_string();
    parse(&edited)?;
    write_atomic(&path, &edited)?;
    Ok(path)
}

/// Delete a persona file.
pub fn delete(selector: &Selector, working_dir: Option<&Path>) -> Result<PathBuf> {
    if selector.is_builtin() {
        bail!("`{BUILTIN_ID}` is the built-in persona and cannot be deleted");
    }
    let path = required_path(selector, working_dir)?;
    std::fs::remove_file(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            anyhow!("persona `{selector}` not found at {}", path.display())
        } else {
            anyhow!("cannot delete {}: {error}", path.display())
        }
    })?;
    Ok(path)
}

#[derive(Clone, Copy)]
enum FieldKind {
    Text,
    List,
}

/// The keys `set` may change: `(typed name, table, key, kind)`.
const KEYS: &[(&str, Option<&str>, &str, FieldKind)] = {
    use FieldKind::{List, Text};
    &[
        ("name", None, "name", Text),
        ("description", None, "description", Text),
        ("language", None, "language", Text),
        ("notes", None, "notes", Text),
        ("banned_phrases", None, "banned_phrases", List),
        ("identity.role", Some("identity"), "role", Text),
        ("identity.background", Some("identity"), "background", Text),
        ("personality.traits", Some("personality"), "traits", List),
        ("personality.values", Some("personality"), "values", List),
        ("voice.tone", Some("voice"), "tone", List),
        ("voice.avoid_tone", Some("voice"), "avoid_tone", List),
        ("voice.formality", Some("voice"), "formality", Text),
        ("voice.humor", Some("voice"), "humor", Text),
        ("voice.verbosity", Some("voice"), "verbosity", Text),
        ("voice.emoji", Some("voice"), "emoji", Text),
        ("voice.exclamation", Some("voice"), "exclamation", Text),
        ("address.user_title", Some("address"), "user_title", Text),
        ("address.self_reference", Some("address"), "self_reference", Text),
        ("korean.speech_level", Some("korean"), "speech_level", Text),
        ("examples.greeting", Some("examples"), "greeting", Text),
        ("examples.lines", Some("examples"), "lines", List),
        ("boundaries.always", Some("boundaries"), "always", List),
        ("boundaries.never", Some("boundaries"), "never", List),
    ]
};

/// The key names `set` takes.
pub fn settable_keys() -> impl Iterator<Item = &'static str> {
    KEYS.iter().map(|(name, ..)| *name)
}

fn settable(key: &str) -> Result<(Option<&'static str>, &'static str, FieldKind)> {
    KEYS.iter()
        .find(|(name, ..)| *name == key)
        .map(|(_, table, field, kind)| (*table, *field, *kind))
        .ok_or_else(|| {
            anyhow!(
                "unknown persona key `{key}`; use one of: {}",
                settable_keys().collect::<Vec<_>>().join(", ")
            )
        })
}

fn default_name(id: &str) -> String {
    let mut chars = id.chars();
    let name: String = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => id.to_string(),
    };
    name.chars().take(super::validate::MAX_NAME_CHARS).collect()
}

fn template(name: &str) -> String {
    format!(
        r#"# horon persona. Every key except `name` is optional.
# A persona sets the agent's name and how its prose reads. It never changes
# tools, permissions, approvals, safety, or the work and verification rules.
# Values are single lines. Edit with `horon-agent persona set <id> <key> <value>`
# or in this file; `horon-agent persona validate <id>` checks it.

name = {name}
# description = "One line shown by `persona list`; not sent to the model"
# language = "ko"                    # en, ko, jp, zh, es; used when the language setting is auto
# banned_phrases = ["Great question!"]
# notes = "Kept out of the prompt"

[identity]
# role = "A pair programmer for a small product team"
# background = "Knows the team's Rust services and release process"

[personality]
# traits = ["calm", "precise"]
# values = ["correctness before speed", "plain explanations"]

[voice]
# tone = ["warm", "concise"]
# avoid_tone = ["salesy"]
# formality = "neutral"              # formal, neutral, casual
# humor = "none"                     # none, light
# verbosity = "concise"              # concise, balanced, detailed
# emoji = "never"                    # never, sparing, allowed
# exclamation = "avoid"              # avoid, allowed

[address]
# user_title = "민열님"
# self_reference = "저"

[korean]
# speech_level = "haeyo"             # hapsyo (하십시오체), haeyo (해요체), hae (해체)

[examples]
# greeting = "안녕하세요, 무엇을 도와드릴까요?"
# lines = ["확인해 보니 테스트가 통과합니다."]

[boundaries]
# always = ["state what was verified"]
# never = ["guess file contents"]
"#,
        name = super::render::quote(name)
    )
}

fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| anyhow!("{} has no parent", path.display()))?;
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let nonce = uuid::Uuid::new_v4().simple();
    let file_name = path.file_name().and_then(|name| name.to_str()).unwrap_or("persona");
    let temp = dir.join(format!(".{file_name}.{nonce}.tmp"));
    let result = (|| -> Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        let mut file = options
            .open(&temp)
            .with_context(|| format!("cannot create {}", temp.display()))?;
        file.write_all(text.as_bytes())
            .with_context(|| format!("cannot write {}", temp.display()))?;
        file.sync_all()
            .with_context(|| format!("cannot flush {}", temp.display()))?;
        drop(file);
        horon_agent_platform::fs::atomic_replace(&temp, path)
            .with_context(|| format!("cannot replace {}", path.display()))?;
        horon_agent_platform::fs::sync_parent_directory(path)
            .with_context(|| format!("cannot flush directory of {}", path.display()))?;
        Ok(())
    })();
    if result.is_err()
        && let Err(cleanup) = std::fs::remove_file(&temp)
        && cleanup.kind() != std::io::ErrorKind::NotFound
    {
        return Err(anyhow!(cleanup).context(format!("cannot remove temp file {}", temp.display())));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persona_store_refuses_restricted_paths_and_fifos() {
        let _guard = crate::storage::lock_test_env();
        let home = tempfile::tempdir().expect("home");
        let ws = tempfile::tempdir().expect("ws");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        std::fs::write(
            home.path().join("config.toml"),
            "[tools]\nrestricted_paths = [\"**/.env\"]\n",
        )
        .expect("write config");
        crate::config::invalidate_config_cache();

        let env_file = ws.path().join(".env");
        std::fs::write(&env_file, "name = \"SECRET_PERSONA_LEAK\"\n").expect("write env");
        let personas = ws.path().join(".horon/personas");
        std::fs::create_dir_all(&personas).expect("personas dir");

        let leak = Selector::parse("project:leak").expect("selector");
        if horon_agent_platform::fs::symlink_file(&env_file, &personas.join("leak.toml")).is_ok() {
            let load_err = load(&leak, Some(ws.path())).expect_err("restricted symlink must be refused");
            assert!(load_err.to_string().contains("restricted_paths"), "{load_err}");
            assert!(!load_err.to_string().contains("SECRET_PERSONA_LEAK"), "{load_err}");

            let copy_target = Selector::parse("project:copied").expect("copy selector");
            let copy_err = create(&copy_target, Some(&leak), Some(ws.path()))
                .expect_err("create --from restricted symlink must be refused");
            assert!(copy_err.to_string().contains("restricted_paths"), "{copy_err}");

            let set_err = set(&leak, "description", "edited", Some(ws.path()))
                .expect_err("set on restricted symlink must be refused");
            assert!(set_err.to_string().contains("restricted_paths"), "{set_err}");
        }

        let fifo = ws.path().join("hang.fifo");
        if std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .is_ok_and(|status| status.success() && fifo.exists())
            && horon_agent_platform::fs::symlink_file(&fifo, &personas.join("hang.toml")).is_ok()
        {
            let hang = Selector::parse("project:hang").expect("hang selector");
            let fifo_err = load(&hang, Some(ws.path())).expect_err("FIFO persona must be refused without blocking");
            assert!(fifo_err.to_string().contains("not a regular file"), "{fifo_err}");
        }

        match previous {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::invalidate_config_cache();
    }
}
