//! What Tern's `/` menu lists for a Horon session, and what a typed line means.
//!
//! Tern draws every ACP command with the same icon, closes the menu at the
//! first space, and offers no argument list. The menu works within that:
//!
//! - A description starts with the command's glyph. Tern draws a private-use
//!   codepoint as an icon, and `packages/tern-plugin/commands.css` moves it into
//!   the row's icon slot.
//! - A command whose argument has known values also lists one row per value
//!   (`effort high`, `persona use editor`), after every command. Tern filters
//!   on the whole name, so typing `/effort` shows all of them. Enter puts the
//!   row in the composer, with room for the argument its hint names.
//! - The menu holds 50 rows, its own commands included, and the catalog is
//!   longer. The commands used most come first, typing narrows to the others,
//!   and `/commands` opens the whole catalog as one list.

use super::text::Text;
use horon_agent_harness_api::{PackageCommandInfo, RuntimeCommand};
use horon_agent_tool_types::Language;
use horon_agent_tool_types::slash::{self, describe, file, words};
use serde_json::{Value, json};
use std::collections::BTreeMap;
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

/// Words of an argument's notation that stand for a value.
const PLACEHOLDERS: &[&str] = &[
    "agent",
    "code",
    "description",
    "device",
    "key",
    "max_chars",
    "model",
    "name",
    "new",
    "old",
    "path",
    "peer",
    "persona",
    "reason",
    "server",
    "value",
    "zone",
];

/// The agents `/agent_models` sets a model for.
pub(in crate::cli::acp) const AGENT_KINDS: &[&str] = &["swarm", "review", "judge", "memory", "ambient"];

/// A longer model catalog is offered under `/switch` and in forms only, not
/// once more for every agent.
const AGENT_MODEL_ROWS: usize = 100;

/// A name a session knows, and what it is.
pub(in crate::cli::acp) type Named = (String, String);

/// The commands only this session has.
#[derive(Clone, Debug, Default)]
pub(in crate::cli::acp) struct SessionCommands {
    pub(in crate::cli::acp) skills: Vec<Named>,
    /// The names a command's argument can take, by command.
    pub(in crate::cli::acp) names: BTreeMap<&'static str, Vec<Named>>,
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
    /// A line that addresses a skill the session has not listed.
    UnknownSkill(String),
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

/// The literal words of one argument, such as `ask` in `<ask|allow>`, and
/// whether it also takes a value that is not one of them.
pub(in crate::cli::acp) fn literals(argument: &str) -> (impl Iterator<Item = &str>, bool) {
    let options = argument.trim_matches(['<', '>', '[', ']']);
    // Beside other words these two name a field, as in `<model|effort>`.
    let field = options.contains('|');
    let stands_for_value =
        move |option: &&str| PLACEHOLDERS.contains(option) && !(field && matches!(*option, "model" | "description"));
    let open = options.split('|').any(|option| stands_for_value(&option));
    (options.split('|').filter(move |option| !stands_for_value(option)), open)
}

/// The names `argument` of `command word` can take, out of `names`. A word that
/// makes something new takes a name nobody knows yet.
pub(in crate::cli::acp) fn takes_known_name(command: &str, word: &str, argument: &str) -> bool {
    let named = ["name", "old", "path", "persona", "server", "device", "peer"];
    let options = argument.trim_matches(['<', '>', '[', ']']);
    options.split('|').any(|option| named.contains(&option))
        && !matches!(word, "new" | "save" | "create")
        && (command, word) != ("dirs", "add")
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

/// The values the first argument of `command word` can take.
fn first_values(command: &str, word: &str, argument: &str, session: &SessionCommands, models: &[String]) -> Vec<Named> {
    let plain = |value: &str| (value.to_owned(), String::new());
    match argument {
        "<agent>" => return AGENT_KINDS.iter().map(|agent| plain(agent)).collect(),
        "<model>" if models.len() > AGENT_MODEL_ROWS => return vec![plain("default")],
        "<model>" => {
            return models
                .iter()
                .map(|model| plain(model))
                .chain([plain("default")])
                .collect();
        }
        _ => {}
    }
    let known = session
        .names
        .get(command)
        .filter(|_| takes_known_name(command, word, argument));
    let mut values: Vec<Named> = known.into_iter().flatten().cloned().collect();
    values.extend(literals(argument).0.map(plain));
    values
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
        row(&name, slash::icon(&name), description, Some("[request]"))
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
        let icon = slash::icon(name);
        for word in offered_words(table) {
            let line = format!("{name} {}", word.name);
            rows.push(row(&line, icon, word.does, word.takes));
        }
        for word in offered_words(table) {
            let Some(takes) = word.takes else { continue };
            let (argument, rest) = takes.split_once(' ').unwrap_or((takes, ""));
            let hint = Some(rest).filter(|rest| !rest.is_empty());
            let values = first_values(table, word.name, argument, session, values.models);
            rows.extend(values.iter().map(|(value, about)| {
                let line = format!("{name} {} {value}", word.name);
                row(&line, icon, if about.is_empty() { word.does } else { about }, hint)
            }));
        }
        // Commands whose first argument is a name rather than a word.
        let direct: Vec<&String> = match name.as_str() {
            "logout" => session
                .names
                .get("logout")
                .into_iter()
                .flatten()
                .map(|(name, _)| name)
                .collect(),
            "subagent_model" if values.models.len() <= AGENT_MODEL_ROWS => values.models.iter().collect(),
            _ => Vec::new(),
        };
        let about = describe(lang, name);
        rows.extend(
            direct
                .iter()
                .map(|value| row(&format!("{name} {value}"), icon, about, None)),
        );
    }
    rows
}

/// The listed skill `address` starts with, and the text after it. A skill name
/// may hold a space, so the longest listed one wins.
fn addressed_skill<'a>(address: &'a str, session: &'a SessionCommands) -> Option<(&'a str, &'a str)> {
    session
        .skills
        .iter()
        .filter_map(|(name, _)| Some((name.as_str(), address.strip_prefix(name.as_str())?)))
        .filter(|(_, rest)| rest.is_empty() || rest.starts_with(char::is_whitespace))
        .max_by_key(|(name, _)| name.len())
        .map(|(name, rest)| (name, rest.trim()))
}

/// What `text` asks for, or `None` when it is a message for the model.
///
/// The order is the terminal client's: built-ins, skills by address, command
/// files, daemon commands, skills by bare name, then package commands.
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
    if line.starts_with("skill:") {
        // Several addresses may follow each other before the request.
        let mut skills: Vec<&str> = Vec::new();
        let mut request = text.trim_end();
        while let Some(address) = request.strip_prefix("/skill:") {
            let Some((name, rest)) = addressed_skill(address, session) else {
                return Some(TernCommand::UnknownSkill(text.to_owned()));
            };
            if !skills.contains(&name) {
                skills.push(name);
            }
            request = rest;
        }
        return Some(TernCommand::Message(slash::skill_message(&skills, request)));
    }
    if let Some(file) = session.files.iter().find(|file| file.name == typed) {
        return Some(TernCommand::Message(file::substitute(&file.command.body, &arguments)));
    }
    if let Some(command) = runtime_command(typed) {
        return Some(TernCommand::Runtime { command, arguments });
    }
    if slash::plain_skill_name(typed) && session.skills.iter().any(|(name, _)| name == typed) {
        return Some(TernCommand::Message(slash::skill_message(&[typed], &arguments)));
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
    fn tern_menu_lists_skills_and_the_names_an_argument_takes() {
        let named = |name: &str| (name.to_owned(), format!("about {name}"));
        let session = SessionCommands {
            skills: vec![named("demo")],
            names: BTreeMap::from([
                ("persona", vec![named("editor")]),
                ("subagents", vec![named("scout")]),
                ("logout", vec![named("work")]),
            ]),
            ..SessionCommands::default()
        };
        let rows = listed(&session);
        let hint = |name: &str| {
            let row = rows.iter().find(|row| row["name"] == name);
            row.unwrap_or_else(|| panic!("/{name} is missing"))["input"]["hint"].as_str()
        };
        assert_eq!(hint("skill:demo"), Some("[request]"));
        assert_eq!(hint("persona use editor"), None);
        assert_eq!(hint("persona session reset"), None);
        assert_eq!(hint("subagents set scout"), Some("<model|effort> <value>"));
        assert_eq!(hint("subagents set all"), Some("<model|effort> <value>"));
        assert_eq!(hint("agent_models review vendor/test-b"), None);
        assert_eq!(hint("agent_models global judge"), Some("<model>"));
        assert_eq!(hint("subagent_model test-a"), None);
        assert_eq!(hint("irc policy deny"), None);
        assert_eq!(hint("irc allow --all"), None);
        assert_eq!(hint("memory backend wiki"), None);
        assert_eq!(hint("logout work"), None);
        let names = names(&rows);
        // A name to be made up, and the notation itself, are not values.
        for absent in [
            "persona new editor",
            "subagents create scout",
            "irc allow peer",
            "timezone session zone",
        ] {
            assert!(!names.contains(&absent), "/{absent}");
        }
    }

    #[test]
    fn an_argument_tells_its_words_from_the_values_it_stands_for() {
        let read = |argument| {
            let (words, open) = literals(argument);
            (words.collect::<Vec<_>>().join(" "), open)
        };
        assert_eq!(read("<model|effort>"), ("model effort".to_owned(), false));
        assert_eq!(read("<model>"), (String::new(), true));
        assert_eq!(read("<peer|--workspace|--all>"), ("--workspace --all".to_owned(), true));
        assert_eq!(read("[max_chars]"), (String::new(), true));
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
        let both = "Read skill://demo and skill://demo review and follow their instructions for this request: go";
        assert_eq!(
            resolve("/skill:demo /skill:demo review go", &session),
            Some(TernCommand::Message(both.into()))
        );
        assert_eq!(
            resolve("/demo now", &session),
            Some(TernCommand::Message(
                "Read skill://demo and follow its instructions for this request: now".into()
            ))
        );
        assert_eq!(
            resolve("/skill:absent now", &session),
            Some(TernCommand::UnknownSkill("/skill:absent now".into()))
        );
        assert_eq!(resolve("/usr/bin/env is missing", &session), None);
        assert_eq!(resolve(" /plan", &session), None);
    }
}
