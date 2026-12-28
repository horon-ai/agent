//! Running a command typed in Tern's composer.
//!
//! A command sent without the value it needs asks for it in a form, which is
//! the only list Tern can show at that point: its menu closes at the first
//! space. A client without form elicitation gets the command's own answer to
//! the bare name instead.

use super::super::*;
use super::menu::{self, Named, TernCommand};
use super::text::Text;
use horon_agent_harness_api::{PackageCommandList, PackageCommandOutcome, RuntimeCommand};
use horon_agent_tool_types::Language;
use horon_agent_tool_types::slash::describe;
use std::collections::BTreeMap;
use std::process::Stdio;
use tokio::process::Command;

/// Key used in `ClientCalls` for a local Tern slash command elicitation.
pub(in crate::cli::acp) const SLASH_CALL_KEY: &str = "slash-command";

/// Longest diff or artifact written into the conversation.
const BODY_BYTES: usize = 64 * 1024;

/// Assistant answers `/links` reads back.
const LINK_ANSWERS: usize = 8;

/// Sessions `/resume` and `/archived` offer.
const SESSION_CHOICES: usize = 50;

/// How long the session's own commands may take to load.
const LOAD_BOUND: Duration = Duration::from_secs(10);

/// What the model is told when `/retry` continues a failed run; the same words
/// `HoronAgentClient::continue_run` sends.
const RETRY_REMINDER: &str = "The previous model request failed with a transient error and this run was resumed \
     automatically. Continue the task from where it left off. Do not repeat tool calls or edits that already \
     completed, and do not ask the user what to do next.";

const SIDE_PREFIX: &str = "This is a side question about the conversation above. Answer it from that conversation \
     and from what the read-only tools can show you. Keep the answer self-contained and concise.";

/// The user message a prompt sends to the daemon.
#[derive(Debug, Default)]
pub(in crate::cli::acp) struct Turn {
    pub(in crate::cli::acp) content: String,
    pub(in crate::cli::acp) system_reminder: Option<String>,
    pub(in crate::cli::acp) expected_run_id: Option<String>,
}

impl Turn {
    pub(in crate::cli::acp) fn message(content: String) -> Self {
        Self {
            content,
            ..Self::default()
        }
    }
}

/// What a command came to.
pub(in crate::cli::acp) enum Ran {
    Reply(String),
    /// The command stands for a message to the model.
    Turn(Turn),
}

/// One row of a form's single choice.
struct Choice {
    value: String,
    title: String,
    description: String,
}

impl Choice {
    fn new(value: impl Into<String>, description: impl Into<String>) -> Self {
        let value = value.into();
        Self {
            title: value.clone(),
            value,
            description: description.into(),
        }
    }
}

fn language() -> Language {
    crate::config::config().effective_language()
}

/// Text as Markdown that keeps its line breaks, or as a block when it is JSON.
fn report(text: &str) -> String {
    let text = text.trim_end();
    if text.starts_with(['{', '[']) && serde_json::from_str::<Value>(text).is_ok() {
        return fenced("json", text);
    }
    if text.contains("```") || text.contains("\n|") {
        return text.to_owned();
    }
    text.lines().collect::<Vec<_>>().join("  \n")
}

/// `text` in a code block whose fence is longer than any run of backticks in it.
fn fenced(kind: &str, text: &str) -> String {
    let mut end = text.len().min(BODY_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let slice = text[..end].trim_end();
    let longest = slice.split(|ch| ch != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let cut = if end < text.len() { "\n…" } else { "" };
    format!("{fence}{kind}\n{slice}{cut}\n{fence}")
}

/// The http(s) links in `text`, without the punctuation around them.
fn links(text: &str) -> impl Iterator<Item = &str> {
    text.split(|ch: char| ch.is_whitespace() || "<>()[]\"'`|".contains(ch))
        .filter(|word| word.starts_with("https://") || word.starts_with("http://"))
        .map(|word| word.trim_end_matches(['.', ',', ';', ':', '!', '?', '*']))
}

enum PickedCommand {
    Command(TernCommand),
    Reply(String),
    Cancelled,
}

impl AcpRuntime {
    /// Run `command`. A refusal is an answer the reader sees, not a failed
    /// prompt.
    pub(in crate::cli::acp) async fn run_tern_command(&self, session: &DaemonSession, command: TernCommand) -> Ran {
        let command = if matches!(command, TernCommand::Builtin { name: menu::ALL, .. }) {
            match self.choose_command(session).await {
                Ok(PickedCommand::Command(command)) => command,
                Ok(PickedCommand::Reply(text)) => return Ran::Reply(text),
                Ok(PickedCommand::Cancelled) => return Ran::Reply(Text::Cancelled.say(language()).to_owned()),
                Err(error) => return Ran::Reply(report(&format!("{error:#}"))),
            }
        } else {
            command
        };
        let command = match command {
            // It may have been installed after the session listed its skills.
            TernCommand::UnknownSkill(line) => {
                if let Err(error) = self.refresh_commands(session).await {
                    return Ran::Reply(report(&format!("{error:#}")));
                }
                match menu::resolve(&line, &session.tern_state.lock().await.commands) {
                    Some(command) => command,
                    None => TernCommand::UnknownSkill(line),
                }
            }
            command => command,
        };
        let ran = match command {
            TernCommand::Message(text) => return Ran::Turn(Turn::message(text)),
            TernCommand::UnknownSkill(line) => {
                let name = line.split_whitespace().next().unwrap_or(&line);
                return Ran::Reply(Text::NoSkill.with(language(), "cmd", name));
            }
            TernCommand::Runtime {
                command: RuntimeCommand::Skills,
                arguments,
            } if arguments.is_empty() => self.choose_skill(session).await,
            TernCommand::Builtin { name, arguments } => self.run_builtin(session, name, arguments).await,
            TernCommand::Runtime { command, arguments } => self.run_runtime(session, command, arguments).await,
            TernCommand::Package {
                package_id,
                command,
                arguments,
            } => run_package(session, package_id, command, &arguments).await,
        };
        ran.unwrap_or_else(|error| Ran::Reply(report(&format!("{error:#}"))))
    }

    /// Show every command and wait for one.
    async fn choose_command(&self, session: &DaemonSession) -> Result<PickedCommand> {
        let rows = self.session_commands(session).await;
        let text = |row: &Value, key: &str| row[key].as_str().unwrap_or("").to_owned();
        let choices: Vec<Choice> = rows
            .iter()
            .filter(|row| row["name"] != menu::ALL)
            .filter(|row| text(row, "name").starts_with("skill:") || !text(row, "name").contains(' '))
            .map(|row| {
                let mut choice = Choice::new(text(row, "name"), "");
                let description = text(row, "description");
                let (icon, words) = description.split_once(' ').unwrap_or(("", &description));
                choice.title = format!("{icon} /{}", choice.value);
                choice.description = words.to_owned();
                choice
            })
            .collect();
        if !supports_elicitation_form(&self.client_capabilities()) {
            let list = choices
                .iter()
                .map(|choice| format!("- `/{}` {}\n", choice.value, choice.description))
                .collect::<String>();
            return Ok(PickedCommand::Reply(report(&list)));
        }
        let picked = match self.choose(session, menu::ALL, choices, None).await? {
            Some(name) if name.starts_with("skill:") => self.address_skill(session, &name).await?,
            Some(name) => menu::resolve(&format!("/{name}"), &session.tern_state.lock().await.commands),
            None => None,
        };
        Ok(picked.map_or(PickedCommand::Cancelled, PickedCommand::Command))
    }

    /// Ask what the skill at `address` should do; nothing typed only loads it.
    async fn address_skill(&self, session: &DaemonSession, address: &str) -> Result<Option<TernCommand>> {
        let message = Text::SkillRequest.with(language(), "cmd", &menu::shown(address));
        let field = json!({ "type": "string" });
        let Some(request) = self.ask(session, address, message, field).await? else {
            return Ok(None);
        };
        Ok(menu::resolve(
            &format!("/{address} {request}"),
            &session.tern_state.lock().await.commands,
        ))
    }

    /// Bare `/skills`: every skill in one list, which holds more than the 50
    /// rows Tern's menu shows for `/skill:`.
    async fn choose_skill(&self, session: &DaemonSession) -> Result<Ran> {
        self.refresh_commands(session).await?;
        let skills = session.tern_state.lock().await.commands.skills.clone();
        if skills.is_empty() || !supports_elicitation_form(&self.client_capabilities()) {
            let (_, message) = runtime(session, RuntimeCommand::Skills, Vec::new()).await?;
            return Ok(Ran::Reply(report(&message)));
        }
        let choices = skills
            .into_iter()
            .map(|(name, about)| Choice::new(name, about))
            .collect();
        let command = match self.choose(session, "skills", choices, None).await? {
            Some(name) => self.address_skill(session, &format!("skill:{name}")).await?,
            None => None,
        };
        Ok(match command {
            Some(TernCommand::Message(text)) => Ran::Turn(Turn::message(text)),
            _ => Ran::Reply(Text::Cancelled.say(language()).to_owned()),
        })
    }

    /// List the session's own commands again and tell the client.
    async fn refresh_commands(&self, session: &DaemonSession) -> Result<()> {
        self.load_session_commands(session).await;
        self.write_available_commands(session).await
    }

    /// Load the commands only this session has.
    pub(in crate::cli::acp) async fn load_session_commands(&self, session: &DaemonSession) {
        let cwd = session.cwd.lock().await.clone();
        let files = tokio::task::spawn_blocking(move || {
            let home = crate::storage::horon_agent_dir()?;
            anyhow::Ok(menu::command_files(Some(&home), cwd.as_deref()))
        });
        let load = async {
            let skills = runtime(session, RuntimeCommand::Skills, Vec::new()).await;
            let packages = runtime(session, RuntimeCommand::PackageCommands, Vec::new()).await;
            let mut names = BTreeMap::new();
            for command in ["persona", "subagents", "modelpreset", "mcp", "dirs", "logout"] {
                names.insert(command, known_names(session, command).await);
            }
            (skills, packages, names)
        };
        let Ok((skills, packages, names)) = tokio::time::timeout(LOAD_BOUND, load).await else {
            crate::logging::warn("ACP: the daemon did not list the session's commands in time");
            return;
        };
        let mut commands = menu::SessionCommands {
            names,
            ..menu::SessionCommands::default()
        };
        match files.await.map_err(anyhow::Error::from).flatten() {
            Ok(files) => commands.files = files,
            Err(error) => crate::logging::warn(&format!("ACP: command files not listed: {error:#}")),
        }
        match skills {
            Ok((data, _)) => {
                commands.skills = data["skills"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|skill| {
                        let description = skill["description"].as_str().unwrap_or("");
                        let line = description.lines().next().unwrap_or("");
                        Some((skill["name"].as_str()?.to_owned(), line.to_owned()))
                    })
                    .collect();
            }
            Err(error) => crate::logging::warn(&format!("ACP: skills not listed: {error:#}")),
        }
        match packages.and_then(|(data, _)| Ok(serde_json::from_value::<PackageCommandList>(data)?)) {
            Ok(list) => commands.packages = list.commands,
            Err(error) => crate::logging::warn(&format!("ACP: package commands not listed: {error:#}")),
        }
        session.tern_state.lock().await.commands = commands;
    }

    async fn run_runtime(&self, session: &DaemonSession, command: RuntimeCommand, arguments: String) -> Result<Ran> {
        let name = menu::runtime_name(command);
        let Some(arguments) = self.complete(session, &name, arguments).await? else {
            return Ok(Ran::Reply(Text::Cancelled.say(language()).to_owned()));
        };
        let (_, message) = runtime(session, command, command.split_arguments(&arguments)).await?;
        // These add, rename or remove names the menu lists.
        if !arguments.is_empty()
            && matches!(
                command,
                RuntimeCommand::Persona
                    | RuntimeCommand::Subagents
                    | RuntimeCommand::ModelPreset
                    | RuntimeCommand::Dirs
            )
        {
            self.refresh_commands(session).await?;
        }
        if matches!(command, RuntimeCommand::ModelPreset | RuntimeCommand::RefreshModelList) {
            self.reload_models(session).await?;
        }
        Ok(Ran::Reply(report(&message)))
    }

    /// Read the model catalog again and tell the client what changed.
    pub(in crate::cli::acp) async fn reload_models(&self, session: &DaemonSession) -> Result<()> {
        let history = *request_model_catalog(session).await?;
        {
            let mut state = session.ui_state.lock().await;
            state.provider_name = history.provider_name.or(state.provider_name.take());
            state.model = history.provider_model.or(state.model.take());
            state.reasoning_effort = history.reasoning_effort.or(state.reasoning_effort.take());
            state.available_models = history.available_models;
        }
        self.write_config_option_update(session).await?;
        self.write_available_commands(session).await
    }

    /// The arguments `name` runs with, asking for what is missing. `None` when
    /// the reader closed the form.
    async fn complete(&self, session: &DaemonSession, name: &str, arguments: String) -> Result<Option<String>> {
        if !supports_elicitation_form(&self.client_capabilities()) {
            return Ok(Some(arguments));
        }
        if let Some(hint) = menu::text_argument(name)
            && arguments.is_empty()
        {
            return self.enter(session, name, hint, None).await;
        }
        // The daemon answers a bare profile with the line that confirms it.
        if name == "logout" && arguments.is_empty() {
            let profiles = known_names(session, name).await;
            if !profiles.is_empty() {
                let choices = profiles.into_iter().map(|(name, about)| Choice::new(name, about));
                return self.choose(session, name, choices.collect(), None).await;
            }
        }
        let words: Vec<_> = menu::offered_words(name).collect();
        let reads = |word: &str| matches!(word, "status" | "show" | "list" | "view");
        let mut arguments = arguments;
        // A single word that only reports is what the bare name does anyway.
        if arguments.is_empty() && !words.is_empty() && !(words.len() == 1 && reads(words[0].name)) {
            let lang = language();
            let mut choices = Vec::with_capacity(words.len() + 1);
            if !words.iter().any(|word| reads(word.name)) {
                let bare = Choice::new(format!("/{name}"), describe::lookup_local(lang, name).unwrap_or(""));
                choices.push(bare);
            }
            choices.extend(words.iter().map(|word| {
                let mut choice = Choice::new(word.name, word.does);
                if let Some(takes) = word.takes {
                    choice.title = format!("{} {takes}", word.name);
                }
                choice
            }));
            let Some(picked) = self.choose(session, name, choices, None).await? else {
                return Ok(None);
            };
            if picked.starts_with('/') {
                return Ok(Some(String::new()));
            }
            arguments = picked;
        }
        let mut typed = arguments.split_whitespace();
        let Some((word, takes)) = typed
            .next()
            .and_then(|first| words.iter().find(|word| word.name == first))
            .and_then(|word| Some((word.name, word.takes?)))
        else {
            return Ok(Some(arguments));
        };
        let mut prompted = false;
        for argument in takes.split(' ').skip(typed.count()) {
            let required = argument.starts_with('<');
            if !required && !(prompted && argument == "[value]") {
                break;
            }
            let line = format!("{name} {arguments}");
            let choices = self.argument_choices(session, name, word, &arguments, argument).await;
            let value = if !choices.is_empty() {
                self.choose(session, &line, choices, None).await?
            } else if required {
                self.enter(session, &line, argument, None).await?
            } else {
                self.enter_optional(session, &line, argument).await?
            };
            let Some(value) = value else {
                return Ok(None);
            };
            prompted = true;
            if !value.is_empty() {
                arguments = format!("{arguments} {value}");
            }
        }
        Ok(Some(arguments))
    }

    /// What to pick `argument` from after `name typed`; empty when it is typed.
    async fn argument_choices(
        &self,
        session: &DaemonSession,
        name: &str,
        word: &str,
        typed: &str,
        argument: &str,
    ) -> Vec<Choice> {
        let plain = |value: &str| Choice::new(value, "");
        let field = typed.rsplit(' ').next().unwrap_or("");
        let state = session.ui_state.lock().await.clone();
        let mut choices: Vec<Choice> = match argument {
            "<model>" => state.available_models.iter().map(|model| plain(model)).collect(),
            "<value>" if field == "model" => state.available_models.iter().map(|model| plain(model)).collect(),
            "<value>" if field == "effort" => super::efforts(&state).into_iter().map(plain).collect(),
            "<agent>" => return menu::AGENT_KINDS.iter().map(|agent| plain(agent)).collect(),
            "<key>" => return crate::persona::store::settable_keys().map(plain).collect(),
            _ => {
                let (literals, open) = menu::literals(argument);
                let mut choices = Vec::new();
                if menu::takes_known_name(name, word, argument) {
                    let known = known_names(session, name).await;
                    choices.extend(known.into_iter().map(|(name, about)| Choice::new(name, about)));
                }
                // With no name to offer, the literals alone would hide that
                // any other value is accepted.
                if !open || !choices.is_empty() {
                    choices.extend(literals.map(plain));
                }
                return choices;
            }
        };
        if !choices.is_empty() {
            if name == "subagents" {
                choices.push(plain("inherit"));
            }
            choices.push(plain("default"));
        }
        choices
    }

    async fn choose(
        &self,
        session: &DaemonSession,
        command: &str,
        choices: Vec<Choice>,
        current: Option<&str>,
    ) -> Result<Option<String>> {
        if choices.is_empty() {
            return Ok(None);
        }
        let message = Text::Choose.with(language(), "cmd", &menu::shown(command));
        let options: Vec<Value> = choices
            .iter()
            .map(|choice| {
                let mut option = json!({ "const": choice.value, "title": choice.title });
                if !choice.description.is_empty() {
                    option["description"] = json!(choice.description);
                }
                option
            })
            .collect();
        let mut field = json!({ "type": "string", "oneOf": options });
        if let Some(current) = current.filter(|current| choices.iter().any(|choice| choice.value == *current)) {
            field["default"] = json!(current);
        }
        let answer = self.ask(session, command, message, field).await?;
        Ok(answer.filter(|answer| choices.iter().any(|choice| choice.value == *answer)))
    }

    async fn enter(
        &self,
        session: &DaemonSession,
        command: &str,
        hint: &str,
        default: Option<&str>,
    ) -> Result<Option<String>> {
        let lang = language();
        let message = Text::Enter
            .with(lang, "cmd", &menu::shown(command))
            .replace("{hint}", hint.trim_matches(['<', '>', '[', ']']));
        self.ask_text(session, command, message, default).await
    }

    async fn enter_optional(&self, session: &DaemonSession, command: &str, hint: &str) -> Result<Option<String>> {
        let lang = language();
        let message = Text::Enter
            .with(lang, "cmd", &menu::shown(command))
            .replace("{hint}", hint.trim_matches(['<', '>', '[', ']']));
        let field = json!({ "type": "string" });
        let answer = self.ask(session, command, message, field).await?;
        Ok(answer.map(|text| text.trim().to_owned()))
    }

    async fn ask_text(
        &self,
        session: &DaemonSession,
        command: &str,
        message: String,
        default: Option<&str>,
    ) -> Result<Option<String>> {
        let mut field = json!({ "type": "string", "minLength": 1 });
        if let Some(default) = default {
            field["default"] = json!(default);
        }
        let answer = self.ask(session, command, message, field).await?;
        Ok(answer
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty()))
    }

    /// Open a form with one field, named after `command`, and wait for its value.
    async fn ask(
        &self,
        session: &DaemonSession,
        command: &str,
        message: String,
        mut field: Value,
    ) -> Result<Option<String>> {
        field["title"] = json!(menu::shown(command));
        let needed = field.get("oneOf").or_else(|| field.get("minLength")).is_some();
        let required: &[&str] = if needed { &["value"] } else { &[] };
        let params = json!({
            "sessionId": session.session_id,
            "mode": "form",
            "message": message,
            "requestedSchema": {
                "type": "object",
                "properties": { "value": field },
                "required": required,
            },
        });
        let waiting = session.v2.get().map(|v2| v2.user_actions().begin());
        let answer = self
            .call_client(session, SLASH_CALL_KEY, "elicitation/create", params)
            .await;
        drop(waiting);
        match answer {
            Ok(result) if result["action"] == "accept" => {
                Ok(Some(result["content"]["value"].as_str().unwrap_or("").to_owned()))
            }
            Ok(_) => Ok(None),
            Err(error) => anyhow::bail!("{}", error.message),
        }
    }

    async fn run_builtin(&self, session: &DaemonSession, name: &'static str, arguments: String) -> Result<Ran> {
        let lang = language();
        let say = |text: Text| Ok(Ran::Reply(text.say(lang).to_owned()));
        let forms = supports_elicitation_form(&self.client_capabilities());
        let arguments = match name {
            "switch" | "model" if arguments.is_empty() && forms => {
                let (models, current) = {
                    let state = session.ui_state.lock().await;
                    (state.available_models.clone(), state.model.clone())
                };
                if models.is_empty() {
                    self.enter(session, name, "<model>", current.as_deref()).await?
                } else {
                    let choices = models.into_iter().map(|model| Choice::new(model, "")).collect();
                    self.choose(session, name, choices, current.as_deref()).await?
                }
            }
            "effort" if arguments.is_empty() && forms => {
                let (efforts, current) = {
                    let state = session.ui_state.lock().await;
                    (super::efforts(&state), state.reasoning_effort.clone())
                };
                let choices = efforts.into_iter().map(|level| Choice::new(level, "")).collect();
                self.choose(session, name, choices, current.as_deref()).await?
            }
            _ => self.complete(session, name, arguments).await?,
        };
        let Some(arguments) = arguments else {
            return say(Text::Cancelled);
        };
        let given = Some(arguments.clone()).filter(|text| !text.is_empty());
        let reply = match name {
            "switch" | "model" => self.run_session_command(session, AcpSlashCommand::Model(given)).await?,
            "effort" => {
                self.run_session_command(session, AcpSlashCommand::Effort(given))
                    .await?
            }
            "models" => {
                let reply = self.run_session_command(session, AcpSlashCommand::Models).await?;
                self.write_available_commands(session).await?;
                reply
            }
            "compact" => {
                let id = session.next_id();
                match answer(session, id, Request::Compact { id, method: None }).await? {
                    ServerEvent::CompactResult { message, .. } => report(&message),
                    other => anyhow::bail!("unexpected reply to compact: {other:?}"),
                }
            }
            "clear-context" => {
                let id = session.next_id();
                let mut reply = session.request(id, &Request::Clear { id }).await?;
                wait_for_done(&mut reply, id).await?;
                return say(Text::ContextCleared);
            }
            "rename" => {
                if given.is_none() {
                    return Ok(Ran::Reply(
                        Text::Enter.with(lang, "cmd", "/rename").replace("{hint}", "title"),
                    ));
                }
                let id = session.next_id();
                let request = Request::RenameSession {
                    id,
                    title: given.clone(),
                };
                let mut reply = session.request(id, &request).await?;
                wait_for_done(&mut reply, id).await?;
                Text::Renamed.with(lang, "name", &arguments)
            }
            "fork" => {
                let child = split(session, false, None).await?;
                open_session(session, &child, lang).await
            }
            "side" => {
                if arguments.is_empty() {
                    return Ok(Ran::Reply(
                        Text::Enter.with(lang, "cmd", "/side").replace("{hint}", "question"),
                    ));
                }
                let (boundary, question) = if arguments == "--at" {
                    return Ok(Ran::Reply(
                        Text::Enter
                            .with(lang, "cmd", "/side")
                            .replace("{hint}", "--at <message> <question>"),
                    ));
                } else if let Some(rest) = arguments.strip_prefix("--at ") {
                    let Some((message, question)) = rest.trim_start().split_once(char::is_whitespace) else {
                        return Ok(Ran::Reply(
                            Text::Enter
                                .with(lang, "cmd", "/side")
                                .replace("{hint}", "--at <message> <question>"),
                        ));
                    };
                    (Some(message.to_owned()), question.trim_start())
                } else {
                    (None, arguments.as_str())
                };
                let child = split(session, true, boundary).await?;
                let question = format!("{SIDE_PREFIX}\n\n{question}");
                horon(session, &["--resume", &child, "run", &question]).await?
            }
            "tools" => {
                let id = session.next_id();
                match answer(session, id, Request::ListTools { id }).await? {
                    ServerEvent::Tools { tools, .. } => tools
                        .iter()
                        .map(|tool| {
                            let line = tool.description.lines().next().unwrap_or("");
                            format!("- `{}`: {line}\n", tool.name)
                        })
                        .collect(),
                    other => anyhow::bail!("unexpected reply to list_tools: {other:?}"),
                }
            }
            "jobs" => self.run_jobs(session, forms, lang).await?,
            "todo" => todos(&session.session_id, lang)?,
            "diff" => diff(session, lang).await?,
            "commit" => self.run_commit(session, given, forms, lang).await?,
            "export" => {
                let path = arguments.as_str();
                if path.is_empty() {
                    return Ok(Ran::Reply(
                        Text::Enter.with(lang, "cmd", "/export").replace("{hint}", "path"),
                    ));
                }
                let out_flag = format!("--out={path}");
                horon(session, &["export", "--html", &out_flag, &session.session_id]).await?;
                Text::Exported.with(lang, "path", path)
            }
            "links" => {
                let history = request_history(session).await?;
                let mut found: Vec<&str> = Vec::new();
                let answers = history
                    .messages
                    .iter()
                    .rev()
                    .filter(|message| message.role == "assistant");
                for link in answers.take(LINK_ANSWERS).flat_map(|message| links(&message.content)) {
                    if !found.contains(&link) {
                        found.push(link);
                    }
                }
                if found.is_empty() {
                    return say(Text::NoLinks);
                }
                found.iter().map(|link| format!("- <{link}>\n")).collect()
            }
            "artifact" => artifacts(&session.session_id, &arguments, lang)?,
            "retry" => return retry(session, lang).await,
            "stats" => {
                let history = request_history(session).await?;
                let Some(totals) = history
                    .token_usage_totals
                    .filter(|totals| totals.messages_with_token_usage > 0)
                else {
                    return say(Text::NoUsage);
                };
                format!(
                    "| input | output | cache read | cache write |\n|---:|---:|---:|---:|\n| {} | {} | {} | {} |",
                    totals.input_tokens,
                    totals.output_tokens,
                    totals.cache_read_input_tokens,
                    totals.cache_creation_input_tokens
                )
            }
            "session" if arguments != "delete" => report(&runtime(session, RuntimeCommand::Info, Vec::new()).await?.1),
            "resume" | "archived" => self.run_sessions(session, name, given, forms, lang).await?,
            "update" => report(&horon(session, &["update"]).await?),
            "clear" => return say(Text::Clear),
            "queue" => return say(Text::Queue),
            _ => Text::TerminalOnly
                .with(lang, "cmd", &format!("`/{name}`"))
                .replace("{open}", &format!("tern plain horon --session {}", session.session_id)),
        };
        Ok(Ran::Reply(reply))
    }

    async fn run_jobs(&self, session: &DaemonSession, forms: bool, lang: Language) -> Result<String> {
        let id = session.next_id();
        let items = match answer(session, id, Request::ListBackgroundWork { id }).await? {
            ServerEvent::BackgroundWorkList { items, .. } => items,
            other => anyhow::bail!("unexpected reply to list_background_work: {other:?}"),
        };
        if items.is_empty() {
            return Ok(Text::NoJobs.say(lang).to_owned());
        }
        let line = |item: &crate::protocol::BackgroundWorkItem| {
            let command = item.command.as_deref().unwrap_or(&item.kind);
            command.lines().next().unwrap_or("").to_owned()
        };
        let list: String = items
            .iter()
            .map(|item| format!("- `{}` {}\n", item.task_id, line(item)))
            .collect();
        // Only a terminal can be stopped; other tools answer `not_cancellable`.
        let terminals: Vec<_> = items.iter().filter(|item| item.kind == "terminal").collect();
        if terminals.is_empty() || !forms {
            return Ok(list);
        }
        let mut choices = vec![Choice {
            value: "keep".to_owned(),
            title: Text::JobKeep.say(lang).to_owned(),
            description: String::new(),
        }];
        choices.extend(terminals.iter().map(|item| Choice {
            value: item.call_id.clone(),
            title: format!("{}: {}", Text::JobStop.say(lang), line(item)),
            description: item.task_id.clone(),
        }));
        let picked = self.choose(session, "jobs", choices, Some("keep")).await?;
        let Some(item) = terminals.iter().find(|item| Some(&item.call_id) == picked.as_ref()) else {
            return Ok(list);
        };
        let id = session.next_id();
        let request = Request::CancelBackgroundTerminal {
            id,
            call_id: item.call_id.clone(),
        };
        match answer(session, id, request).await? {
            ServerEvent::ToolCallCancelResult {
                accepted: false,
                reason,
                ..
            } => anyhow::bail!(reason.unwrap_or_else(|| "not_cancellable".to_owned())),
            _ => Ok(Text::JobStopping.with(lang, "id", &item.task_id)),
        }
    }

    /// Commit exactly the staged set the reader confirmed.
    async fn run_commit(
        &self,
        session: &DaemonSession,
        message: Option<String>,
        forms: bool,
        lang: Language,
    ) -> Result<String> {
        let stat = git(session, &["diff", "--cached", "--stat"]).await?;
        if stat.trim().is_empty() {
            return Ok(Text::NothingStaged.say(lang).to_owned());
        }
        if !forms {
            return Ok(fenced("", &stat));
        }
        let reviewed = git(session, &["write-tree"]).await?;
        let prompt = format!("{}\n\n{}", Text::CommitMessage.say(lang), fenced("", &stat));
        let Some(message) = self.ask_text(session, "commit", prompt, message.as_deref()).await? else {
            return Ok(Text::Cancelled.say(lang).to_owned());
        };
        if git(session, &["write-tree"]).await? != reviewed {
            return Ok(Text::StagedMoved.say(lang).to_owned());
        }
        Ok(fenced("", &git(session, &["commit", "-m", &message]).await?))
    }

    async fn run_sessions(
        &self,
        session: &DaemonSession,
        name: &str,
        wanted: Option<String>,
        forms: bool,
        lang: Language,
    ) -> Result<String> {
        let archived = name == "archived";
        let picked = match wanted {
            Some(id) => {
                crate::session::event_store_api::SessionId::parse(&id)
                    .map_err(|_| anyhow::anyhow!("invalid session id: {id}"))?;
                id
            }
            None => {
                let cwd = session.cwd.lock().await.clone();
                let rows = tokio::task::spawn_blocking(catalog_rows).await??;
                let mut choices = saved_sessions(rows, cwd.as_deref(), archived, &session.session_id);
                choices.truncate(SESSION_CHOICES);
                if choices.is_empty() {
                    let none = if archived { Text::NoArchived } else { Text::NoSessions };
                    return Ok(none.say(lang).to_owned());
                }
                let choices: Vec<Choice> = choices
                    .into_iter()
                    .map(|(id, title, updated)| Choice {
                        title: title.unwrap_or_else(|| id.clone()),
                        description: format!("{updated} · {id}"),
                        value: id,
                    })
                    .collect();
                if !forms {
                    let row = |choice: &Choice| format!("- {} ({})\n", choice.title, choice.description);
                    return Ok(choices.iter().map(row).collect());
                }
                match self.choose(session, name, choices, None).await? {
                    Some(id) => id,
                    None => return Ok(Text::Cancelled.say(lang).to_owned()),
                }
            }
        };
        if archived {
            horon(session, &["session", "restore", &picked]).await?;
            let restored = Text::Restored.with(lang, "id", &picked);
            return Ok(format!("{restored} {}", open_session(session, &picked, lang).await));
        }
        Ok(open_session(session, &picked, lang).await)
    }
}

/// The names a command of this session already knows.
async fn known_names(session: &DaemonSession, name: &str) -> Vec<Named> {
    let (command, arguments, list, key) = match name {
        "persona" => (RuntimeCommand::Persona, "list", "personas", "selector"),
        "subagents" => (RuntimeCommand::Subagents, "list", "subagents", "name"),
        "modelpreset" => (RuntimeCommand::ModelPreset, "list", "presets", ""),
        "mcp" => (RuntimeCommand::Mcp, "", "servers", "name"),
        "dirs" => (RuntimeCommand::Dirs, "list", "additional_dirs", ""),
        "irc" => (RuntimeCommand::Irc, "peers", "external_peers", "session_id"),
        "remote" => (RuntimeCommand::Remote, "status", "devices", "id"),
        "logout" => {
            let mut profiles: Vec<_> = crate::config::config().providers.keys().cloned().collect();
            profiles.sort_unstable();
            return profiles.into_iter().map(|profile| (profile, String::new())).collect();
        }
        _ => return Vec::new(),
    };
    let data = match runtime(session, command, command.split_arguments(arguments)).await {
        Ok((data, _)) => data,
        Err(error) => {
            crate::logging::warn(&format!("ACP: /{name} list: {error:#}"));
            return Vec::new();
        }
    };
    data[list]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let value = entry.as_str().or_else(|| entry[key].as_str())?;
            let about = ["description", "handle", "name"]
                .into_iter()
                .filter(|about| *about != key)
                .find_map(|about| entry[about].as_str());
            Some((value.to_owned(), about.unwrap_or("").to_owned()))
        })
        .collect()
}

/// The first event that answers request `id`, past its acknowledgment.
async fn answer(session: &DaemonSession, id: u64, request: Request) -> Result<ServerEvent> {
    let mut reply = session.request(id, &request).await?;
    loop {
        match reply.next().await? {
            ServerEvent::Ack { .. } => {}
            ServerEvent::Error { message, .. } => anyhow::bail!(message),
            event => return Ok(event),
        }
    }
}

async fn runtime(session: &DaemonSession, command: RuntimeCommand, args: Vec<String>) -> Result<(Value, String)> {
    let id = session.next_id();
    let request = Request::RuntimeCommand {
        id,
        command: menu::runtime_name(command),
        args,
    };
    match answer(session, id, request).await? {
        ServerEvent::RuntimeCommandResult { data, message, .. } => Ok((data, message)),
        other => anyhow::bail!("unexpected reply to a runtime command: {other:?}"),
    }
}

async fn run_package(session: &DaemonSession, package_id: String, command: String, arguments: &str) -> Result<Ran> {
    let mut args = vec![package_id, command];
    args.extend(arguments.split_whitespace().map(str::to_owned));
    let (data, message) = runtime(session, RuntimeCommand::PackageCommand, args).await?;
    let outcome: PackageCommandOutcome = serde_json::from_value(data)?;
    Ok(match (outcome.text, outcome.output) {
        (Some(text), _) => Ran::Turn(Turn::message(text)),
        (None, output) => Ran::Reply(report(&output.unwrap_or(message))),
    })
}

async fn split(session: &DaemonSession, consult: bool, boundary: Option<String>) -> Result<String> {
    let id = session.next_id();
    let request = Request::Split { id, consult, boundary };
    match answer(session, id, request).await? {
        ServerEvent::SplitResponse { new_session_id, .. } => Ok(new_session_id),
        other => anyhow::bail!("unexpected reply to split: {other:?}"),
    }
}

/// Continue the last run when it ended for a reason another attempt can fix.
/// The daemon decides again when the message arrives.
async fn retry(session: &DaemonSession, lang: Language) -> Result<Ran> {
    let id = session.next_id();
    let state = match answer(session, id, Request::GetRuntimeState { id }).await? {
        ServerEvent::RuntimeState { state, .. } => state,
        other => anyhow::bail!("unexpected reply to get_runtime_state: {other:?}"),
    };
    let stop = &state["last_stop"];
    let retryable = matches!(
        stop["cause"].as_str(),
        Some("provider_error" | "timeout" | "interrupted_unknown")
    );
    Ok(match stop["run_id"].as_str().filter(|_| retryable) {
        Some(run_id) => Ran::Turn(Turn {
            content: String::new(),
            system_reminder: Some(RETRY_REMINDER.to_owned()),
            expected_run_id: Some(run_id.to_owned()),
        }),
        None => Ran::Reply(Text::NothingToRetry.say(lang).to_owned()),
    })
}

fn todos(session_id: &str, lang: Language) -> Result<String> {
    let todos = crate::todo::load_todos(session_id)?;
    if todos.is_empty() {
        return Ok(Text::NoTodos.say(lang).to_owned());
    }
    Ok(todos
        .iter()
        .map(|todo| match todo.status.as_str() {
            "completed" => format!("- [x] {}\n", todo.content),
            "pending" => format!("- [ ] {}\n", todo.content),
            status => format!("- [ ] {} ({status})\n", todo.content),
        })
        .collect())
}

fn artifacts(session_id: &str, wanted: &str, lang: Language) -> Result<String> {
    let wanted = wanted.trim_start_matches("artifact://");
    if !wanted.is_empty() {
        let id = wanted
            .parse()
            .map_err(|_| anyhow::anyhow!("/artifact takes the number of an artifact"))?;
        let path = crate::artifacts::path(session_id, id)?;
        let text = String::from_utf8_lossy(&std::fs::read(&path)?).into_owned();
        return Ok(format!("`{}`\n\n{}", path.display(), fenced("", &text)));
    }
    let saved = crate::artifacts::saved(session_id)?;
    if saved.is_empty() {
        return Ok(Text::NoArtifacts.say(lang).to_owned());
    }
    Ok(saved
        .iter()
        .map(|(id, tool, bytes)| format!("- `/artifact {id}` {tool}, {bytes} bytes\n"))
        .collect())
}

async fn diff(session: &DaemonSession, lang: Language) -> Result<String> {
    let mut parts = Vec::new();
    for (label, args) in [("staged", &["diff", "--cached"][..]), ("unstaged", &["diff"][..])] {
        let text = git(session, args).await?;
        if !text.trim().is_empty() {
            parts.push(format!("**{label}**\n\n{}", fenced("diff", &text)));
        }
    }
    let new = git(session, &["ls-files", "--others", "--exclude-standard"]).await?;
    if !new.trim().is_empty() {
        parts.push(format!("**untracked**\n\n{}", fenced("", &new)));
    }
    Ok(if parts.is_empty() {
        Text::NoChanges.say(lang).to_owned()
    } else {
        parts.join("\n\n")
    })
}

/// Show `id` in a tab beside this chat, or say how to open it.
async fn open_session(session: &DaemonSession, id: &str, lang: Language) -> String {
    // Tern names its own executable to the programs it runs in a pane.
    if let (Some(tern), Some(_)) = (std::env::var_os("TERN_EXE"), std::env::var_os("TERN_PANE")) {
        let mut command = Command::new(&tern);
        command.args(["new", "tab"]);
        if let Some(cwd) = session.cwd.lock().await.as_ref() {
            command.arg("--cwd").arg(cwd);
        }
        command.arg("--").arg(&tern).args(["acp", "horon", "--resume", id]);
        match output(command).await {
            Ok(_) => return Text::OpenedTab.with(lang, "id", id),
            Err(error) => crate::logging::warn(&format!("ACP: no new Tern tab for {id}: {error:#}")),
        }
    }
    Text::OpenWith.with(lang, "open", &format!("tern acp horon --resume {id}"))
}

/// Run this same Horon as a command and return what it printed.
async fn horon(session: &DaemonSession, args: &[&str]) -> Result<String> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .args(args)
        // Set for this adapter's own process, not for a separate command.
        .env_remove("HORON_AGENT_PROTOCOL_MODE")
        .env_remove("HORON_AGENT_TOOL_PROFILE");
    if let Some(cwd) = session.cwd.lock().await.as_ref() {
        command.current_dir(cwd);
    }
    output(command).await
}

async fn git(session: &DaemonSession, args: &[&str]) -> Result<String> {
    let mut command = Command::new("git");
    command.args(args).env("GIT_TERMINAL_PROMPT", "0");
    if let Some(cwd) = session.cwd.lock().await.as_ref() {
        command.current_dir(cwd);
    }
    output(command).await
}

/// Standard output of `command`, or what it said when it failed. The process
/// ends with the prompt that started it.
async fn output(mut command: Command) -> Result<String> {
    let done = command.stdin(Stdio::null()).kill_on_drop(true).output().await?;
    if done.status.success() {
        return Ok(String::from_utf8_lossy(&done.stdout).into_owned());
    }
    let said = if done.stderr.is_empty() {
        &done.stdout
    } else {
        &done.stderr
    };
    anyhow::bail!("{}", String::from_utf8_lossy(said).trim())
}
