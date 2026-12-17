//! The persona verbs shared by the CLI and the `persona` runtime command.
//!
//! Each verb returns the JSON a client can read and the text a person reads,
//! so every refusal rule lives here once.

use std::path::Path;

use anyhow::{Result, bail};
use serde_json::{Value, json};

use super::schema::PersonaFile;
use super::store::{self, BUILTIN_ID, Scope, Selector};
use super::{ResolvedPersona, configured_selector, resolve};

/// Where the active selection came from.
pub fn source(session_selector: Option<&str>) -> &'static str {
    if session_selector.is_some() {
        return "session";
    }
    // The same rule the config loader applies: only a valid, non-project id
    // in the environment selects anything.
    let env_applies = match std::env::var("HORON_AGENT_PERSONA") {
        Ok(raw) => matches!(Selector::parse(&raw), Ok(selector) if !selector.is_project()),
        Err(_) => false,
    };
    if env_applies {
        "env"
    } else if configured_selector().is_some() {
        "config"
    } else {
        "default"
    }
}

/// `status`: the active persona and where it came from.
pub fn status(session_selector: Option<&str>, working_dir: Option<&Path>) -> (Value, String) {
    let resolved = resolve(session_selector, working_dir);
    let source = source(session_selector);
    let mut message = format!(
        "Active persona: {} ({}, source: {source})\nName: {}",
        resolved.selector,
        resolved.scope.as_str(),
        resolved.name
    );
    if let Some(warning) = &resolved.warning {
        message.push_str(&format!("\nWarning: {warning}"));
    }
    (status_json(&resolved, source), message)
}

fn status_json(resolved: &ResolvedPersona, source: &str) -> Value {
    json!({
        "active": resolved.selector,
        "scope": resolved.scope.as_str(),
        "name": resolved.name,
        "source": source,
        "language": resolved.language.map(|language| language.as_str()),
        "warning": resolved.warning,
    })
}

/// `show [selector]`: one persona's fields; the active one without a selector.
pub fn show(
    selector: Option<&str>,
    session_selector: Option<&str>,
    working_dir: Option<&Path>,
) -> Result<(Value, String)> {
    let Some(raw) = selector else {
        let resolved = resolve(session_selector, working_dir);
        let source = source(session_selector);
        let mut header = format!("Active persona: {} (source: {source})", resolved.selector);
        if let Some(warning) = &resolved.warning {
            header.push_str(&format!("\nWarning: {warning}"));
        }
        let mut data = status_json(&resolved, source);
        let details = if resolved.is_builtin() {
            builtin_details()
        } else {
            let selector = parse(&resolved.selector)?;
            let persona = store::load(&selector, working_dir)?;
            let text = details(&persona, &selector, working_dir);
            data["persona"] = json!(persona);
            text
        };
        return Ok((data, format!("{header}\n{details}")));
    };
    let selector = parse(raw)?;
    if selector.is_builtin() {
        return Ok((
            json!({"selector": BUILTIN_ID, "scope": Scope::BuiltIn.as_str(), "name": "Horon"}),
            format!("Persona: {BUILTIN_ID}\n{}", builtin_details()),
        ));
    }
    let persona = store::load(&selector, working_dir)?;
    let data = json!({
        "selector": selector.to_string(),
        "scope": selector.scope().as_str(),
        "persona": persona,
    });
    Ok((
        data,
        format!("Persona: {selector}\n{}", details(&persona, &selector, working_dir)),
    ))
}

/// `list`: every persona, the active one marked.
pub fn list(session_selector: Option<&str>, working_dir: Option<&Path>) -> (Value, String) {
    let active = resolve(session_selector, working_dir).selector;
    let entries = store::list(working_dir);
    let mut lines = Vec::with_capacity(entries.len());
    let mut rows = Vec::with_capacity(entries.len());
    for entry in &entries {
        let selector = entry.selector.to_string();
        let marker = if selector == active { "*" } else { " " };
        let detail = match (&entry.error, &entry.description) {
            (Some(error), _) => format!("invalid: {error}"),
            (None, Some(description)) => description.clone(),
            (None, None) => String::new(),
        };
        lines.push(
            format!(
                "{marker} {selector}  {}  ({})  {detail}",
                entry.name.as_deref().unwrap_or("-"),
                entry.selector.scope().as_str()
            )
            .trim_end()
            .to_string(),
        );
        rows.push(json!({
            "selector": selector,
            "scope": entry.selector.scope().as_str(),
            "name": entry.name,
            "description": entry.description,
            "error": entry.error,
        }));
    }
    (json!({"active": active, "personas": rows}), lines.join("\n"))
}

/// `use <id>`: make a built-in or global persona the default for new sessions.
pub fn use_global(raw: &str, working_dir: Option<&Path>) -> Result<(Value, String)> {
    let selector = parse(raw)?;
    if selector.is_project() {
        bail!("`{selector}` is a project persona: project personas can only be selected for a session");
    }
    if !selector.is_builtin() {
        store::load(&selector, working_dir)?;
    }
    crate::config::Config::set_persona_active(Some(selector.id()))?;
    Ok((
        json!({"active": selector.to_string(), "scope": selector.scope().as_str(), "source": "config"}),
        format!("Default persona set to `{selector}`."),
    ))
}

/// `reset`: back to the built-in persona.
pub fn reset_global() -> Result<(Value, String)> {
    crate::config::Config::set_persona_active(Some(BUILTIN_ID))?;
    Ok((
        json!({"active": BUILTIN_ID, "scope": Scope::BuiltIn.as_str(), "source": "config"}),
        format!("Default persona reset to the built-in `{BUILTIN_ID}`."),
    ))
}

/// `new <selector> [from]`.
pub fn create(raw: &str, from: Option<&str>, working_dir: Option<&Path>) -> Result<(Value, String)> {
    let selector = parse(raw)?;
    let from = from.map(parse).transpose()?;
    let path = store::create(&selector, from.as_ref(), working_dir)?;
    Ok((
        json!({"selector": selector.to_string(), "path": path}),
        format!("Created persona `{selector}` at {}", path.display()),
    ))
}

/// `set <selector> <key> <value>`.
pub fn set(raw: &str, key: &str, value: &str, working_dir: Option<&Path>) -> Result<(Value, String)> {
    let selector = parse(raw)?;
    let path = store::set(&selector, key, value, working_dir)?;
    Ok((
        json!({"selector": selector.to_string(), "key": key, "path": path}),
        format!("Updated `{key}` of persona `{selector}`."),
    ))
}

/// `delete <selector>`. Refuses the persona `[persona] active` names.
pub fn delete(raw: &str, working_dir: Option<&Path>) -> Result<(Value, String)> {
    let selector = parse(raw)?;
    if selector.is_builtin() {
        bail!("`{BUILTIN_ID}` is the built-in persona and cannot be deleted");
    }
    if !selector.is_project() && configured_selector().as_deref() == Some(selector.id()) {
        bail!(
            "`{selector}` is the default persona; run `persona reset` or `persona use` another one before deleting it"
        );
    }
    let path = store::delete(&selector, working_dir)?;
    Ok((
        json!({"selector": selector.to_string(), "path": path}),
        format!("Deleted persona `{selector}` ({}).", path.display()),
    ))
}

/// `validate <selector>`.
pub fn validate(raw: &str, working_dir: Option<&Path>) -> Result<(Value, String)> {
    let selector = parse(raw)?;
    if selector.is_builtin() {
        return Ok((
            json!({"selector": BUILTIN_ID, "valid": true}),
            format!("`{BUILTIN_ID}` is the built-in persona."),
        ));
    }
    let persona = store::load(&selector, working_dir)?;
    let chars = super::render::render_section(&persona).chars().count();
    Ok((
        json!({"selector": selector.to_string(), "valid": true, "section_chars": chars}),
        format!(
            "Persona `{selector}` is valid ({chars} of {} characters rendered).",
            super::validate::MAX_SECTION_CHARS
        ),
    ))
}

fn parse(raw: &str) -> Result<Selector> {
    Ok(Selector::parse(raw)?)
}

fn builtin_details() -> String {
    "Scope: built-in\n\
     Name: Horon\n\
     Description: Built-in default persona: the identity and style rules of the base prompt\n\
     Identity: an autonomous agent that works on the user's machine through tools; it identifies as Horon and claims no maker, company, team, or model identity\n\
     Style: plain, considerate language, English unless the response language or user says otherwise; brief explanations of necessary terms; completion summaries under five lines; no em dashes"
        .to_string()
}

fn details(persona: &PersonaFile, selector: &Selector, working_dir: Option<&Path>) -> String {
    let mut lines = vec![
        format!("Scope: {}", selector.scope().as_str()),
        format!("Name: {}", persona.name),
    ];
    let mut add = |label: &str, value: Option<String>| {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            lines.push(format!("{label}: {value}"));
        }
    };
    let join = |values: &[String]| (!values.is_empty()).then(|| values.join(", "));
    add("Description", persona.description.clone());
    add(
        "Language",
        persona
            .language
            .as_deref()
            .map(|raw| match crate::config::Language::parse_strict(raw) {
                Ok(language) => language.as_str().to_string(),
                Err(_) => raw.to_string(),
            }),
    );
    add("Role", persona.identity.role.clone());
    add("Background", persona.identity.background.clone());
    add("Personality", join(&persona.personality.traits));
    add("Values", join(&persona.personality.values));
    add("Tone", join(&persona.voice.tone));
    add("Avoid tone", join(&persona.voice.avoid_tone));
    add(
        "Formality",
        persona.voice.formality.map(|value| value.as_str().to_string()),
    );
    add("Humor", persona.voice.humor.map(|value| value.as_str().to_string()));
    add(
        "Length",
        persona.voice.verbosity.map(|value| value.as_str().to_string()),
    );
    add("Emoji", persona.voice.emoji.map(|value| value.as_str().to_string()));
    add(
        "Exclamation marks",
        persona.voice.exclamation.map(|value| value.as_str().to_string()),
    );
    add(
        "Korean speech level",
        persona.korean.speech_level.map(|level| level.korean_name().to_string()),
    );
    add("Address the user as", persona.address.user_title.clone());
    add("Refer to yourself as", persona.address.self_reference.clone());
    add("Avoid phrases", join(&persona.banned_phrases));
    add("Greeting", persona.examples.greeting.clone());
    add("Example lines", join(&persona.examples.lines));
    add("Always", join(&persona.boundaries.always));
    add("Never", join(&persona.boundaries.never));
    if let Ok(Some(path)) = selector.path(working_dir) {
        lines.push(format!("File: {}", path.display()));
    }
    lines.join("\n")
}
