//! `/subagents`: list and manage the named subagent roles for any client.
//!
//! The command reads and writes through [`crate::agent_defs::store`], the same
//! store `horon agents` uses, so a role has one set of rules whichever surface
//! changed it. Definitions are written to the user scope; the project scope is
//! read when the session's workspace is trusted. After a change the session's
//! roster of custom roles is re-captured, so the next request names the new set
//! to the model.

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::agent::Agent;
use crate::agent_defs::AgentDefinition;
use crate::agent_defs::selection::{Layers, Origin, Selection, definition_model, select};
use crate::agent_defs::store::{self, Changes, Draft, Roots, Scope, Setting};
use crate::config::Config;

const USAGE: &str = "Usage: /subagents [list | show <name> | set <name|all> model|effort <value|inherit|default> \
    | create <name> <description> | edit <name> description|prompt|tools|model|effort <value> \
    | rename <old> <new> | delete <name> | reset <name>]";

/// Answer one `/subagents` request. `args` are the words after the command.
///
/// The daemon's runtime-command dispatch calls this; tests drive the same code
/// with the agent a turn hands it.
pub(super) fn execute(agent: &mut Agent, args: &[String]) -> Result<(Value, String)> {
    let roots = Roots {
        project: crate::agent_defs::trusted_project_root(agent.working_dir().map(std::path::Path::new)),
        home: crate::storage::horon_agent_dir()?,
    };
    let action = args.first().map(|word| word.to_ascii_lowercase());
    let words: Vec<&str> = args.iter().skip(1).map(String::as_str).collect();
    match (action.as_deref(), words.as_slice()) {
        (None | Some("list"), []) => Ok(list(agent, &roots)),
        (Some("show"), [name]) => show(agent, &roots, name),
        (Some("set"), [target, field, value]) => set(agent, &roots, target, field, value),
        (Some("create"), [name, description @ ..]) if !description.is_empty() => {
            let description = description.join(" ");
            let draft = Draft {
                name: name.trim().to_string(),
                prompt: description.clone(),
                description,
                ..Draft::default()
            };
            let path = store::create(&roots, Scope::User, draft)?;
            changed(
                agent,
                &roots,
                name,
                format!(
                    "Created {:?}: {}. Its prompt is the description; replace it with `/subagents edit {} prompt <text>` \
                     or, for a long prompt, `horon agents edit {} --prompt-file <path>`.",
                    name.trim(),
                    path.display(),
                    name.trim(),
                    name.trim()
                ),
            )
        }
        (Some("edit"), [name, field, value @ ..]) if !value.is_empty() => {
            let changes = edit_changes(field, &value.join(" "))?;
            let path = store::edit(&roots, name, Scope::User, changes)?;
            changed(
                agent,
                &roots,
                name,
                format!("Updated {:?}: {}", name.trim(), path.display()),
            )
        }
        (Some("rename"), [old, new]) => {
            let path = store::rename(&roots, old, new)?;
            changed(
                agent,
                &roots,
                new,
                format!("Renamed {:?} to {:?}: {}", old.trim(), new.trim(), path.display()),
            )
        }
        (Some("delete"), [name]) => {
            let path = store::delete(&roots, name)?;
            agent.refresh_subagent_roster();
            let (mut data, message) = list(agent, &roots);
            data["deleted"] = json!(name.trim());
            Ok((
                data,
                format!("Deleted {:?}: {}\n{message}", name.trim(), path.display()),
            ))
        }
        (Some("reset"), [name]) => {
            let removed = store::reset(&roots, name, false)?;
            let summary = if removed.is_empty() {
                format!(
                    "{:?} is already built-in: no override file found; its [subagents.{}] settings are cleared",
                    name.trim(),
                    name.trim()
                )
            } else {
                removed
                    .iter()
                    .map(|path| format!("Removed {}", path.display()))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            changed(agent, &roots, name, summary)
        }
        _ => bail!("{USAGE}"),
    }
}

fn set(agent: &mut Agent, roots: &Roots, target: &str, field: &str, value: &str) -> Result<(Value, String)> {
    let chosen = if value.eq_ignore_ascii_case("default") {
        Setting::Clear
    } else {
        Setting::Set(value.to_string())
    };
    let (model, effort) = match field.to_ascii_lowercase().as_str() {
        "model" => (chosen, Setting::Keep),
        "effort" => (Setting::Keep, chosen),
        _ => bail!("{USAGE}"),
    };
    store::set(roots, target, model, effort)?;
    if target.trim() == "all" {
        agent.refresh_subagent_roster();
        return Ok(list(agent, roots));
    }
    changed(
        agent,
        roots,
        target,
        format!("Set {:?} {field} to {value}", target.trim()),
    )
}

/// The definition fields one `edit` word names.
fn edit_changes(field: &str, text: &str) -> Result<Changes> {
    let mut changes = Changes::default();
    match field.to_ascii_lowercase().as_str() {
        "description" => changes.description = Some(text.to_string()),
        "prompt" => changes.prompt = Some(text.to_string()),
        "tools" => changes.tools = Some(parse_tools(text)),
        "model" => changes.model = Some(clearable(text)),
        "effort" => changes.effort = Some(clearable(text)),
        _ => bail!("{USAGE}"),
    }
    Ok(changes)
}

/// `all` lifts the tool restriction; otherwise a comma-separated allow list.
fn parse_tools(raw: &str) -> Option<Vec<String>> {
    let raw = raw.trim();
    if raw.eq_ignore_ascii_case("all") {
        return None;
    }
    Some(
        raw.split(',')
            .map(str::trim)
            .filter(|tool| !tool.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// `default` removes a stored value; anything else is stored as given.
fn clearable(value: &str) -> Option<String> {
    (!value.trim().eq_ignore_ascii_case("default")).then(|| value.to_string())
}

/// Re-capture the roster after a successful change and answer with the entry.
fn changed(agent: &mut Agent, roots: &Roots, name: &str, summary: String) -> Result<(Value, String)> {
    agent.refresh_subagent_roster();
    let (data, message) = show(agent, roots, name)?;
    Ok((data, format!("{summary}\n{message}")))
}

fn list(agent: &Agent, roots: &Roots) -> (Value, String) {
    // Reading never fails on a config.toml that does not parse: it shows what
    // the runtime would use.
    let config = Config::load();
    let session_model = agent.subagent_model();
    let preset = agent.model_preset_name();
    let offered = agent.provider_handle().available_models_for_switching();
    let entries: Vec<(AgentDefinition, Selection)> = roots
        .discover()
        .into_iter()
        .map(|definition| {
            let selection = selection_for(
                &definition,
                &config,
                session_model.as_deref(),
                preset.as_deref(),
                &offered,
            );
            (definition, selection)
        })
        .collect();
    let data = json!({
        "defaults": {"model": config.agents.task_model, "effort": config.agents.task_effort},
        "subagents": entries
            .iter()
            .map(|(definition, selection)| entry_json(definition, selection, false))
            .collect::<Vec<_>>(),
    });
    let mut lines = Vec::new();
    if roots.project.is_none() {
        lines.push("Project definitions are hidden until the workspace is trusted.".to_string());
    }
    let defaults: Vec<String> = [
        ("model", &config.agents.task_model),
        ("effort", &config.agents.task_effort),
    ]
    .into_iter()
    .filter_map(|(label, value)| {
        let value = value.as_deref().map(str::trim).filter(|value| !value.is_empty())?;
        Some(format!("{label} {value}"))
    })
    .collect();
    if !defaults.is_empty() {
        lines.push(format!("Defaults for every subagent: {}", defaults.join(", ")));
    }
    if entries.is_empty() {
        lines.push("No agent definitions found.".to_string());
    }
    for (definition, selection) in &entries {
        lines.push(entry_line(definition, selection));
    }
    (data, lines.join("\n"))
}

fn show(agent: &Agent, roots: &Roots, name: &str) -> Result<(Value, String)> {
    let config = Config::load();
    let name = name.trim();
    let definitions = roots.discover();
    let Some(definition) = definitions.iter().find(|definition| definition.name == name) else {
        let known: Vec<_> = definitions.iter().map(|definition| definition.name.as_str()).collect();
        bail!("Unknown subagent '{name}'. Known subagents: {}", known.join(", "));
    };
    let selection = selection_for(
        definition,
        &config,
        agent.subagent_model().as_deref(),
        agent.model_preset_name().as_deref(),
        &agent.provider_handle().available_models_for_switching(),
    );
    let message = format!("{}\nprompt:\n{}", entry_line(definition, &selection), definition.prompt);
    Ok((entry_json(definition, &selection, true), message))
}

fn selection_for(
    definition: &AgentDefinition,
    config: &Config,
    session_model: Option<&str>,
    preset: Option<&str>,
    offered: &[String],
) -> Selection {
    select(&Layers {
        preset: preset
            .and_then(|name| config.model_presets.get(name))
            .map_or([None, None], |preset| preset.subagent_layers(&definition.name)),
        setting: config.subagents.get(&definition.name),
        definition_model: definition_model(definition.model.as_deref(), offered),
        definition_effort: definition.effort.as_deref(),
        session_model,
        task_model: config.agents.task_model.as_deref(),
        task_effort: config.agents.task_effort.as_deref(),
    })
}

fn entry_line(definition: &AgentDefinition, selection: &Selection) -> String {
    let mut line = format!("{} ({})", definition.name, definition.source.as_str());
    if let Some(description) = &definition.description {
        line.push_str(&format!(": {description}"));
    }
    line.push_str(&format!(
        "\n  model: {}\n  effort: {}",
        describe(selection.model.as_deref(), selection.model_from),
        describe(selection.effort.as_deref(), selection.effort_from),
    ));
    if let Some(tools) = &definition.tools {
        line.push_str(&format!("\n  tools: {}", tools.join(", ")));
    }
    let without = Vec::from_iter(definition.without());
    if !without.is_empty() {
        line.push_str(&format!("\n  without: {}", without.join(", ")));
    }
    for note in definition.notes() {
        line.push_str(&format!("\n  note: {note}"));
    }
    line
}

fn describe(value: Option<&str>, origin: Origin) -> String {
    match value {
        Some(value) => format!("{value} ({})", origin.as_str()),
        None => format!("inherit ({})", origin.as_str()),
    }
}

/// The same fields `horon agents list --json` prints, plus the prompt for `show`.
fn entry_json(definition: &AgentDefinition, selection: &Selection, with_prompt: bool) -> Value {
    let mut entry = json!({
        "name": definition.name,
        "source": definition.source.as_str(),
        "path": definition.path.display().to_string(),
        "builtin": store::is_builtin(&definition.name),
        "description": definition.description,
        "tools": definition.tools,
        "without": definition.without(),
        "notes": definition.notes(),
        "model": selection.model,
        "model_from": selection.model_from.as_str(),
        "effort": selection.effort,
        "effort_from": selection.effort_from.as_str(),
    });
    if with_prompt {
        entry["prompt"] = Value::String(definition.prompt.clone());
    }
    entry
}

#[cfg(test)]
#[path = "subagents_command_tests.rs"]
mod tests;
