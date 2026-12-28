//! `/modelpreset`: list, apply and manage `[model_presets]` for any client.

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::agent::Agent;
use crate::config::Config;

const USAGE: &str = "Usage: /modelpreset [<name> | list | preview <name> | apply <name> | off | save <name> | delete <name> | default <name|off>]";

/// The words that need a name after them.
const VERBS: [&str; 5] = ["preview", "apply", "save", "delete", "default"];

pub(super) fn execute(agent: &mut Agent, args: &[String]) -> Result<(Value, String)> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    // A name on its own applies the preset, as `/model <name>` does.
    let named = |name: &str| Config::load().model_presets.contains_key(name);
    let words = match words.as_slice() {
        [name] if !matches!(*name, "list" | "off") && named(name) => vec!["apply", name],
        _ => words,
    };
    match words.as_slice() {
        [] | ["list"] => Ok(list(agent)),
        [action @ ("preview" | "apply"), name] => {
            let config = Config::load();
            let Some(preset) = config.model_presets.get(*name) else {
                bail!("Unknown model preset: {name}");
            };
            let apply = *action == "apply";
            let unknown = agent.model_preset(name, preset, apply, false)?;
            if apply {
                // Attached clients learn the new model and effort from the catalog push.
                crate::bus::Bus::global().publish_models_updated();
            }
            let mut data = json!({"name": name, "applied": apply, "preset": preset});
            let mut message = if apply {
                format!("Applied model preset '{name}'.")
            } else {
                serde_json::to_string_pretty(preset)?
            };
            if !unknown.is_empty() {
                message.push_str(&format!("\nNo subagent named: {}", unknown.join(", ")));
                data["unknown_subagents"] = json!(unknown);
            }
            Ok((data, message))
        }
        ["off"] => {
            let message = match agent.clear_model_preset()? {
                Some(name) => format!("Stopped using model preset '{name}'; the main model and effort stay."),
                None => "No model preset is active.".to_string(),
            };
            Ok((json!({"active": null}), message))
        }
        ["save", name] => {
            let preset = agent.capture_model_preset()?;
            let replaced = Config::save_model_preset(name, preset.clone())?;
            // The session now uses what it just saved.
            agent.adopt_model_preset(name)?;
            let verb = if replaced { "Replaced" } else { "Saved" };
            Ok((
                json!({"name": name, "replaced": replaced, "preset": preset}),
                format!("{verb} model preset '{name}'."),
            ))
        }
        ["delete", name] => {
            if !agent.delete_model_preset(name)? {
                bail!("Unknown model preset: {name}");
            }
            Ok((json!({"deleted": name}), format!("Deleted model preset '{name}'.")))
        }
        ["default", name] => {
            let chosen = (*name != "off").then_some(*name);
            if let Some(name) = chosen
                && !Config::load().model_presets.contains_key(name)
            {
                bail!("Unknown model preset: {name}");
            }
            Config::set_default_model_preset(chosen)?;
            let message = match chosen {
                Some(name) => format!("New sessions start with model preset '{name}'."),
                None => "New sessions start without a model preset.".to_string(),
            };
            Ok((json!({"default": chosen}), message))
        }
        [name] if !VERBS.contains(name) => bail!("Unknown model preset: {name}\n{USAGE}"),
        _ => bail!("{USAGE}"),
    }
}

fn list(agent: &Agent) -> (Value, String) {
    let config = Config::load();
    let active = agent.model_preset_name();
    let default = config.agents.model_preset;
    let names: Vec<_> = config.model_presets.keys().collect();
    let data = json!({"presets": names, "active": active, "default": default});
    if names.is_empty() {
        return (
            data,
            "No model presets. `/modelpreset save <name>` saves the current choices.".to_string(),
        );
    }
    let lines: Vec<String> = names
        .iter()
        .map(|name| {
            let mut marks = Vec::new();
            if active.as_deref() == Some(name.as_str()) {
                marks.push("active");
            }
            if default.as_deref() == Some(name.as_str()) {
                marks.push("default");
            }
            if marks.is_empty() {
                name.to_string()
            } else {
                format!("{name} ({})", marks.join(", "))
            }
        })
        .collect();
    (data, lines.join("\n"))
}

#[cfg(test)]
#[path = "model_preset_tests.rs"]
mod tests;
