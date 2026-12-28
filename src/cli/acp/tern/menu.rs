//! What Tern's `/` menu lists for a Horon session, and what a typed line means.
//!
//! Tern draws every ACP command with the same icon, closes the menu at the
//! first space, and offers no argument list. The menu works within that:
//!
//! - A description starts with the command's glyph. Tern draws a private-use
//!   codepoint as an icon, and `packages/tern-plugin/commands.css` moves it into
//!   the row's icon slot.
//! - A command whose argument has known values also lists one row per value
//!   (`effort high`), after every command. Tern filters on the whole name, so
//!   typing `/effort` shows all of them, and Enter sends the row as typed.
//! - The menu holds 50 rows, its own commands included, and the catalog is
//!   longer. The commands used most come first, typing narrows to the others,
//!   and `/commands` opens the whole catalog as one list.

use super::text::Text;
use horon_agent_harness_api::{PackageCommandInfo, RuntimeCommand};
use horon_agent_tool_types::Language;
use horon_agent_tool_types::slash::{self, describe, file, words};
use serde_json::{Value, json};
use std::path::Path;

/// Commands Tern answers itself. A row with one of these names is Tern's own,
/// so an advertised one never shows.
const TERN_NAMES: &[&str] = &[
    "agent", "agents", "config", "copy", "exit", "help", "log", "mode", "model", "new", "quit", "rewind", "sessions",
];

/// Horon's `/agents` sets the model of each agent, while Tern's lists running
/// subagents. The Horon command stays reachable under this name.
const AGENT_MODELS: &str = "agent_models";

/// Opens the whole catalog.
pub(in crate::cli::acp) const ALL: &str = "commands";

/// The commands people reach for most, which fill the unfiltered menu.
const FIRST: &[&str] = &[
    ALL,
    "switch",
    "effort",
    "models",
    "plan",
    "compact",
    "context",
    "clear-context",
    "resume",
    "fork",
    "rename",
    "session",
    "stats",
    "skills",
    "mcp",
    AGENT_MODELS,
    "subagents",
    "subagent",
    "review",
    "judge",
    "diff",
    "commit",
    "todo",
    "jobs",
    "goal",
    "loop",
    "memory",
    "persona",
    "side",
    "export",
    "tools",
    "retry",
    "fast",
    "dirs",
    "modelpreset",
    "language",
    "info",
];

/// Commands whose work is the terminal client's own screen. They answer with
/// where to find it, so they come last.
const LAST: &[&str] = &[
    "clear",
    "initiatives",
    "keys",
    "live",
    "note",
    "pin",
    "queue",
    "record",
    "replay",
    "settings",
    "unpin",
    "voice",
];

/// Commands that need free text, and what they ask for.
const TEXT_ARGUMENTS: &[(&str, &str)] = &[
    ("export", "<path>"),
    ("rename", "<title>"),
    ("side", "<question>"),
    ("subagent", "<task>"),
];

/// The commands only this session has.
#[derive(Clone, Debug, Default)]
pub(in crate::cli::acp) struct SessionCommands {
    /// Name and description of each skill.
    pub(in crate::cli::acp) skills: Vec<(String, String)>,
    pub(in crate::cli::acp) packages: Vec<PackageCommandInfo>,
    pub(in crate::cli::acp) files: Vec<CommandFile>,
}

/// One markdown command file.
#[derive(Clone, Debug)]
pub(in crate::cli::acp) struct CommandFile {
    name: String,
    command: file::ParsedCommand,
}

/// The values a session offers for `/switch` and `/effort`.
pub(in crate::cli::acp) struct Values<'a> {
    pub(in crate::cli::acp) models: &'a [String],
    pub(in crate::cli::acp) efforts: &'a [&'static str],
}

/// What a line typed in Tern asks for.
#[derive(Debug, PartialEq)]
pub(in crate::cli::acp) enum TernCommand {
    /// A command the adapter answers.
    Builtin { name: &'static str, arguments: String },
    /// A command the daemon answers.
    Runtime { command: RuntimeCommand, arguments: String },
    /// A command an installed package supplies.
    Package {
        package_id: String,
        command: String,
        arguments: String,
    },
    /// A skill or command file: the text the model gets.
    Message(String),
}

/// Read the user's and the project's command files, project first on a clash.
pub(in crate::cli::acp) fn command_files(home: Option<&Path>, cwd: Option<&Path>) -> Vec<CommandFile> {
    let mut files: Vec<CommandFile> = Vec::new();
    let directories = [
        home.map(|home| home.join("commands")),
        cwd.map(|cwd| cwd.join(".horon/commands")),
    ];
    let entries = directories.into_iter().flatten().flat_map(|directory| {
        match std::fs::read_dir(&directory) {
            Ok(entries) => Some(entries),
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    crate::logging::warn(&format!("ACP: cannot read {}: {error}", directory.display()));
                }
                None
            }
        }
        .into_iter()
        .flatten()
    });
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "md") || !path.is_file() {
            continue;
        }
        let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if name.is_empty() || name.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
            continue;
        }
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                files.retain(|known| known.name != name);
                files.push(CommandFile {
                    name: name.to_owned(),
                    command: file::parse(&text),
                });
            }
            Err(error) => crate::logging::warn(&format!("ACP: cannot read {}: {error}", path.display())),
        }
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    files
}

/// The name the protocol gives a daemon command.
pub(in crate::cli::acp) fn runtime_name(command: RuntimeCommand) -> String {
    match serde_json::to_value(command) {
        Ok(Value::String(name)) => name,
        _ => String::new(),
    }
}

fn runtime_command(name: &str) -> Option<RuntimeCommand> {
    let name = if name == AGENT_MODELS { "agents" } else { name };
    RuntimeCommand::LISTED
        .iter()
        .copied()
        .find(|command| runtime_name(*command) == name)
}

/// A command the daemon answers although the terminal client owns its name.
fn answered_by_daemon(name: &str) -> bool {
    matches!(name, "skills" | "mcp" | "swarm" | "language" | "timezone")
}

/// The fixed words of `command`, without other spellings and without the words
/// that only mean something to the terminal client.
pub(in crate::cli::acp) fn offered_words(command: &str) -> impl Iterator<Item = &'static words::Word> {
    let terminal_only: &[&str] = if command == "language" { &["ui", "reply"] } else { &[] };
    words::subcommands(command)
        .unwrap_or(&[])
        .iter()
        .filter(move |word| word.same_as.is_none() && !terminal_only.contains(&word.name))
}

/// `line` with the name the menu gives its command.
pub(in crate::cli::acp) fn shown(line: &str) -> String {
    match line.strip_prefix("agents") {
        Some(rest) if rest.is_empty() || rest.starts_with(' ') => format!("/{AGENT_MODELS}{rest}"),
        _ => format!("/{line}"),
    }
}

/// What `command` asks for when it is sent without the text it needs.
pub(in crate::cli::acp) fn text_argument(command: &str) -> Option<&'static str> {
    TEXT_ARGUMENTS
        .iter()
        .find(|(name, _)| *name == command)
        .map(|(_, hint)| *hint)
}

fn describe(lang: Language, name: &str) -> &'static str {
    let look = |lang| match name {
        ALL => Some(Text::AllCommands.say(lang)),
        "models" => describe::lookup_harness(lang, "refresh_model_list"),
        AGENT_MODELS => describe::lookup_harness(lang, "agents"),
        _ => describe::lookup_local(lang, name).or_else(|| describe::lookup_harness(lang, name)),
    };
    look(lang).or_else(|| look(Language::En)).unwrap_or("")
}

fn row(name: &str, icon: char, description: &str, hint: Option<&str>) -> Value {
    let mut row = json!({ "name": name, "description": format!("{icon} {description}") });
    if let Some(hint) = hint {
        row["input"] = json!({ "hint": hint });
    }
    row
}

/// Every row of the menu, in the shape of ACP `availableCommands`.
pub(in crate::cli::acp) fn rows(lang: Language, session: &SessionCommands, values: &Values<'_>) -> Vec<Value> {
    let mut names: Vec<String> = slash::BUILTIN_NAMES.iter().map(|name| (*name).to_owned()).collect();
    names.extend(RuntimeCommand::LISTED.iter().map(|command| runtime_name(*command)));
    names.push(ALL.to_owned());
    names.push("models".to_owned());
    names.push(AGENT_MODELS.to_owned());
    names.retain(|name| !TERN_NAMES.contains(&name.as_str()));
    names.sort_unstable_by_key(|name| {
        let place = FIRST.iter().position(|first| first == name).unwrap_or(FIRST.len());
        (LAST.contains(&name.as_str()), place, name.clone())
    });
    names.dedup();

    // A command file runs in place of a daemon command of the same name.
    let filed = |name: &str| {
        session
            .files
            .iter()
            .find(|file| file.name == name && slash::builtin_name(name).is_none() && !matches!(name, ALL | "models"))
    };
    let mut rows: Vec<Value> = names
        .iter()
        .filter(|name| filed(name).is_none())
        .map(|name| {
            let hint = text_argument(name).or(match name.as_str() {
                "switch" => Some("<model>"),
                "effort" => Some("<level>"),
                "goal" => Some("<token-budget> <objective>"),
                "loop" => Some("[10m] [x5] <prompt>"),
                "commit" => Some("[message]"),
                _ => None,
            });
            row(name, slash::icon(name), describe(lang, name), hint)
        })
        .collect();
    rows.extend(session.packages.iter().map(|package| {
        row(
            &package.name,
            slash::icon(&package.name),
            &package.description,
            package.argument_hint.as_deref(),
        )
    }));
    rows.extend(
        session
            .files
            .iter()
            .filter(|file| filed(&file.name).is_some())
            .map(|file| {
                let fallback;
                let description = match &file.command.description {
                    Some(description) => description,
                    None => {
                        fallback = file::fallback_description(&file.command.body);
                        &fallback
                    }
                };
                let hint = file.command.argument_hint.as_deref();
                row(&file.name, slash::icon("file"), description, hint)
            }),
    );
    rows.extend(session.skills.iter().map(|(name, description)| {
        let name = format!("skill:{name}");
        row(&name, slash::icon(&name), description, None)
    }));

    let switch = slash::icon("switch");
    rows.extend(
        values
            .models
            .iter()
            .map(|model| row(&format!("switch {model}"), switch, "", None)),
    );
    let effort = slash::icon("effort");
    rows.extend(
        values
            .efforts
            .iter()
            .map(|level| row(&format!("effort {level}"), effort, "", None)),
    );
    for name in names.iter().filter(|name| filed(name).is_none()) {
        let table = if name == AGENT_MODELS { "agents" } else { name };
        rows.extend(offered_words(table).map(|word| {
            row(
                &format!("{name} {}", word.name),
                slash::icon(name),
                word.does,
                word.takes,
            )
        }));
    }
    rows
}

/// What `text` asks for, or `None` when it is a message for the model.
///
/// The order is the terminal client's: built-ins, skills by address, command
/// files, daemon commands, then package commands.
pub(in crate::cli::acp) fn resolve(text: &str, session: &SessionCommands) -> Option<TernCommand> {
    // A leading space is how an ACP client sends a slash literally.
    let line = text.trim_end().strip_prefix('/')?;
    let (typed, arguments) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let arguments = arguments.trim().to_owned();
    if let Some(name) = ["models", ALL].into_iter().find(|name| *name == typed) {
        return Some(TernCommand::Builtin { name, arguments });
    }
    if let Some(name) = slash::builtin_name(typed) {
        return Some(match runtime_command(name).filter(|_| answered_by_daemon(name)) {
            Some(command) => TernCommand::Runtime { command, arguments },
            None => TernCommand::Builtin { name, arguments },
        });
    }
    if let Some(address) = line.strip_prefix("skill:") {
        // A skill name may hold a space, so the longest listed one wins.
        let (name, request) = session
            .skills
            .iter()
            .filter_map(|(name, _)| Some((name, address.strip_prefix(name.as_str())?)))
            .filter(|(_, rest)| rest.is_empty() || rest.starts_with(char::is_whitespace))
            .max_by_key(|(name, _)| name.len())?;
        let request = request.trim();
        return Some(TernCommand::Message(if request.is_empty() {
            format!("Read skill://{name} and follow its instructions.")
        } else {
            format!("Read skill://{name} and follow its instructions for this request: {request}")
        }));
    }
    if let Some(file) = session.files.iter().find(|file| file.name == typed) {
        return Some(TernCommand::Message(file::substitute(&file.command.body, &arguments)));
    }
    if let Some(command) = runtime_command(typed) {
        return Some(TernCommand::Runtime { command, arguments });
    }
    let package = session.packages.iter().find(|package| package.name == typed)?;
    Some(TernCommand::Package {
        package_id: package.package_id.clone(),
        command: package.command.clone(),
        arguments,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODELS: &[&str] = &["test-a", "vendor/test-b"];

    fn listed(session: &SessionCommands) -> Vec<Value> {
        let models: Vec<String> = MODELS.iter().map(|model| (*model).to_owned()).collect();
        let values = Values {
            models: &models,
            efforts: &["low", "high"],
        };
        rows(Language::Ko, session, &values)
    }

    fn names(rows: &[Value]) -> Vec<&str> {
        rows.iter().filter_map(|row| row["name"].as_str()).collect()
    }

    /// Tern shows 50 rows and keeps 13 for itself.
    #[test]
    fn tern_menu_starts_with_the_way_to_everything() {
        let rows = listed(&SessionCommands::default());
        assert_eq!(names(&rows)[..3], ["commands", "switch", "effort"]);
    }

    /// Every command the terminal client lists is in the menu with a
    /// description and an icon of its own, unless Tern owns the name.
    #[test]
    fn tern_menu_lists_every_command_with_a_description_and_an_icon() {
        let rows = listed(&SessionCommands::default());
        let mut expected: Vec<String> = slash::BUILTIN_NAMES.iter().map(|name| (*name).to_owned()).collect();
        expected.extend(RuntimeCommand::LISTED.iter().map(|command| runtime_name(*command)));
        for name in expected.iter().filter(|name| !TERN_NAMES.contains(&name.as_str())) {
            let row = rows
                .iter()
                .find(|row| row["name"] == name.as_str())
                .unwrap_or_else(|| panic!("/{name} is missing"));
            let description = row["description"].as_str().unwrap_or_default();
            let (icon, words) = description.split_once(' ').unwrap_or_default();
            assert!(!words.is_empty(), "/{name} has no description");
            assert_ne!(icon, slash::icon("file").to_string(), "/{name} has no icon");
        }
        assert!(names(&rows).contains(&"agent_models"), "Tern's /agents hides Horon's");
    }

    #[test]
    fn tern_menu_lists_every_value_after_the_commands() {
        let rows = listed(&SessionCommands::default());
        let names = names(&rows);
        let matching = |head: &str| -> Vec<&str> {
            names
                .iter()
                .copied()
                .filter(|name| name.split(' ').next() == Some(head))
                .collect()
        };
        assert_eq!(matching("switch"), ["switch", "switch test-a", "switch vendor/test-b"]);
        assert_eq!(matching("effort"), ["effort", "effort low", "effort high"]);
        assert_eq!(
            matching("fast"),
            ["fast", "fast status", "fast on", "fast off", "fast flex", "fast auto"]
        );
        let first_value = names.iter().position(|name| name.contains(' ')).expect("values");
        assert!(names[first_value..].iter().all(|name| name.contains(' ')), "{names:?}");
    }

    #[test]
    fn tern_menu_resolves_a_line_as_the_terminal_does() {
        let session = SessionCommands {
            skills: vec![("demo".into(), String::new()), ("demo review".into(), String::new())],
            files: vec![CommandFile {
                name: "review".into(),
                command: file::parse("Check $1 now"),
            }],
            ..SessionCommands::default()
        };
        let runtime = |command, arguments: &str| {
            Some(TernCommand::Runtime {
                command,
                arguments: arguments.into(),
            })
        };
        assert_eq!(
            resolve("/tz Asia/Seoul", &session),
            runtime(RuntimeCommand::Timezone, "Asia/Seoul")
        );
        assert_eq!(
            resolve("/agent_models show", &session),
            runtime(RuntimeCommand::Agents, "show")
        );
        assert_eq!(
            resolve("/review src", &session),
            Some(TernCommand::Message("Check src now".into()))
        );
        assert_eq!(
            resolve("/skill:demo review the diff", &session),
            Some(TernCommand::Message(
                "Read skill://demo review and follow its instructions for this request: the diff".into()
            ))
        );
        assert_eq!(resolve("/usr/bin/env is missing", &session), None);
        assert_eq!(resolve(" /plan", &session), None);
    }
}
