//! Command-line argument parsing and SDK connection defaults for `horon-tui`.

use horon_agent_tool_types::{LanguageSetting, TimezoneSetting};

use horon_agent_sdk::RuntimeCommand;

use crate::sdk_bridge::Command;
use crate::{gallery, settings};

/// Parsed command line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Args {
    /// Socket to connect to instead of the resolved default.
    pub socket: Option<std::path::PathBuf>,
    /// Existing session to attach to instead of creating one.
    pub session: Option<String>,
    /// Open the list of this directory's main sessions on start, the list
    /// `/resume` shows, so the reader picks the one to continue.
    pub resume: bool,
    /// Objective and token ceiling for a new session.
    pub goal: Option<String>,
    pub goal_budget: Option<u64>,
    /// Start the new session in read-only plan mode.
    pub plan: bool,
    /// Working directory for a session this client creates.
    pub cwd: Option<std::path::PathBuf>,
    /// Extra workspace directories for the attached session, in the order given.
    pub add_dirs: Vec<std::path::PathBuf>,
    /// Extra settings files, applied in the order given.
    pub config: Vec<std::path::PathBuf>,
    /// `[model_presets.<name>]` to apply to the attached session.
    pub model_preset: Option<String>,
    /// Model to give the attached session, as `/model` takes it.
    pub model: Option<String>,
    /// Interface and agent response language override for this launch.
    pub language: Option<LanguageSetting>,
    /// IANA timezone override for this launch (`auto` or canonical IANA name).
    pub timezone: Option<TimezoneSetting>,
    /// Gallery scene to preview instead of connecting, if the flag was given.
    ///
    /// `--gallery` alone resolves to [`gallery::FIRST`], so the field carries
    /// the scene either way and `run` has one branch to take.
    pub gallery: Option<String>,
    /// Motion preset for this launch, over every settings file.
    pub motion: Option<settings::MotionMode>,
    /// Spinner interval for this launch, in milliseconds.
    pub spinner_interval: Option<i64>,
    /// Frame limit for this launch, in frames a second.
    pub max_fps: Option<i64>,
    /// Start with the model's reasoning hidden, whatever the setting says.
    pub hide_thinking: bool,
    /// Leave the terminal window title alone for this launch.
    pub no_title: bool,
    /// Print the version and exit.
    pub version: bool,
    /// Print the usage and exit.
    pub help: bool,
}

impl Args {
    /// What the launch flags ask of the session, in the order they apply.
    ///
    /// The preset and the extra roots go before the goal, so its first turn
    /// already sees them.
    pub(crate) fn startup_commands(&self) -> Vec<Command> {
        let ask = |command, arguments| Command::Runtime { command, arguments };
        let preset = self
            .model_preset
            .clone()
            .map(|name| ask(RuntimeCommand::ModelPreset, vec!["apply".to_string(), name]));
        // After the preset: a model named for this launch wins over it.
        let model = self.model.clone().map(Command::Model);
        let roots = self.add_dirs.iter().map(|directory| {
            ask(
                RuntimeCommand::Dirs,
                vec!["add".to_string(), directory.display().to_string()],
            )
        });
        let goal = self
            .goal
            .clone()
            .zip(self.goal_budget)
            .map(|(title, budget)| ask(RuntimeCommand::Goal, vec![budget.to_string(), title]));
        let plan = self.plan.then(|| ask(RuntimeCommand::Plan, vec!["on".to_string()]));
        let language = self.language.map(|language| {
            let arguments = vec!["session".to_string(), language.as_str().to_string()];
            ask(RuntimeCommand::Language, arguments)
        });
        let timezone = self.timezone.map(|timezone| {
            let arguments = vec!["session".to_string(), timezone.as_str().to_string()];
            ask(RuntimeCommand::Timezone, arguments)
        });
        preset
            .into_iter()
            .chain(model)
            .chain(roots)
            .chain(goal)
            .chain(plan)
            .chain(language)
            .chain(timezone)
            .collect()
    }

    /// Parse the arguments after the program name.
    pub fn parse<I>(args: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = String>,
    {
        let mut parsed = Self::default();
        let mut arguments = args.into_iter();
        while let Some(argument) = arguments.next() {
            // The motion flags share one setting family and take both spellings,
            // so they are read and converted together instead of one arm per
            // flag per spelling.
            if settings::motion::LaunchFlag::read(
                &argument,
                &mut arguments,
                &mut parsed.motion,
                &mut parsed.spinner_interval,
                &mut parsed.max_fps,
            )? {
                continue;
            }
            match argument.as_str() {
                "--version" | "-V" => parsed.version = true,
                "--help" | "-h" => parsed.help = true,
                "--gallery" => parsed.gallery = Some(gallery::FIRST.to_string()),
                "--hide-thinking" => parsed.hide_thinking = true,
                "--no-title" => parsed.no_title = true,
                "--socket" => match arguments.next() {
                    Some(path) => parsed.socket = Some(path.into()),
                    None => return Err("--socket needs a path".to_string()),
                },
                "--session" => match arguments.next() {
                    Some(session) if !session.is_empty() => parsed.session = Some(session),
                    _ => return Err("--session needs a session id".to_string()),
                },
                "--resume" => parsed.resume = true,
                "--goal" => parsed.goal = Some(parse_goal(arguments.next().as_deref())?),
                "--plan" => parsed.plan = true,
                "--goal-budget" => parsed.goal_budget = Some(parse_goal_budget(arguments.next().as_deref())?),
                "--cwd" => match arguments.next() {
                    Some(path) => parsed.cwd = Some(path.into()),
                    None => return Err("--cwd needs a directory".to_string()),
                },
                "--add-dir" => match arguments.next() {
                    Some(path) if !path.is_empty() => parsed.add_dirs.push(path.into()),
                    _ => return Err("--add-dir needs a directory".to_string()),
                },
                "--config" => match arguments.next() {
                    Some(path) if !path.is_empty() => parsed.config.push(path.into()),
                    _ => return Err("--config needs a file".to_string()),
                },
                "--model-preset" => match arguments.next() {
                    Some(name) if !name.is_empty() => parsed.model_preset = Some(name),
                    _ => return Err("--model-preset needs a preset name".to_string()),
                },
                "--model" => match arguments.next() {
                    Some(name) if !name.is_empty() => parsed.model = Some(name),
                    _ => return Err("--model needs a model name".to_string()),
                },
                "--language" => match arguments.next() {
                    Some(value) if !value.trim().is_empty() => {
                        parsed.language = Some(LanguageSetting::parse_strict(&value).map_err(|err| err.to_string())?);
                    }
                    _ => return Err("--language needs a language code (auto, en, ko, jp, zh, es)".to_string()),
                },
                "--timezone" | "--tz" => match arguments.next() {
                    Some(raw) => {
                        parsed.timezone =
                            Some(TimezoneSetting::parse_strict(&raw).map_err(|err| format!("{argument}: {err}"))?);
                    }
                    None => return Err(format!("{argument} needs an IANA timezone or auto")),
                },
                other => match other.split_once('=') {
                    Some(("--socket" | "--session" | "--cwd" | "--config" | "--model-preset" | "--model", "")) => {
                        return Err(format!("{} needs a value", other.trim_end_matches('=')));
                    }
                    Some(("--language", "")) => {
                        return Err("--language needs a language code (auto, en, ko, jp, zh, es)".to_string());
                    }
                    Some(("--language", value)) => {
                        parsed.language = Some(LanguageSetting::parse_strict(value).map_err(|err| err.to_string())?);
                    }
                    Some(("--timezone" | "--tz", "")) => {
                        return Err(format!(
                            "{} needs an IANA timezone or auto",
                            other.trim_end_matches('=')
                        ));
                    }
                    Some(("--timezone" | "--tz", raw)) => {
                        parsed.timezone =
                            Some(TimezoneSetting::parse_strict(raw).map_err(|err| {
                                format!("{}: {err}", other.split('=').next().unwrap_or("--timezone"))
                            })?);
                    }
                    Some(("--gallery", "")) => {
                        return Err("--gallery needs a scene name after '='".to_string());
                    }
                    Some(("--gallery", scene)) => parsed.gallery = Some(scene.to_string()),
                    Some(("--socket", path)) => parsed.socket = Some(path.into()),
                    Some(("--session", session)) => parsed.session = Some(session.to_string()),
                    Some(("--goal", title)) => parsed.goal = Some(parse_goal(Some(title))?),
                    Some(("--goal-budget", budget)) => {
                        parsed.goal_budget = Some(parse_goal_budget(Some(budget))?);
                    }
                    Some(("--cwd", path)) => parsed.cwd = Some(path.into()),
                    Some(("--add-dir", "")) => {
                        return Err("--add-dir needs a value".to_string());
                    }
                    Some(("--add-dir", path)) => parsed.add_dirs.push(path.into()),
                    Some(("--config", path)) => parsed.config.push(path.into()),
                    Some(("--model-preset", name)) => parsed.model_preset = Some(name.to_string()),
                    Some(("--model", name)) => parsed.model = Some(name.to_string()),
                    _ => return Err(format!("unknown argument: {other}")),
                },
            }
        }
        if parsed.goal.is_some() != parsed.goal_budget.is_some() {
            return Err("--goal and --goal-budget must be used together".into());
        }
        if parsed.resume && parsed.session.is_some() {
            return Err("--resume opens the session list; use --session <id> alone to attach to one".into());
        }
        let resumes = parsed.session.is_some() || parsed.resume;
        if parsed.plan && (resumes || parsed.gallery.is_some()) {
            return Err("--plan can only be used when starting a new session".into());
        }
        if parsed.goal.is_some() && (resumes || parsed.gallery.is_some()) {
            return Err("--goal can only be used when starting a new session".into());
        }
        Ok(parsed)
    }
}

/// Connect options for a socket override, keeping every other SDK default.
///
/// `ensure_runtime` stays on: an app that only works once the user has started
/// two daemons by hand is indistinguishable from a broken one.
///
/// `supports_ask_requests` and `supports_permission_requests` are on because
/// this client draws both prompts and answers them interactively: without them
/// the daemon refuses/resolves without waiting for a human response.
pub fn connect_options(socket: Option<std::path::PathBuf>) -> horon_agent_sdk::ConnectOptions {
    horon_agent_sdk::ConnectOptions {
        socket_path: socket,
        client_name: format!("horon-tui/{}", horon_agent_build_meta::version()),
        ensure_runtime: true,
        supports_ask_requests: true,
        supports_permission_requests: true,
        ..horon_agent_sdk::ConnectOptions::default()
    }
}

fn parse_goal(value: Option<&str>) -> Result<String, &'static str> {
    match value {
        Some(title) if !title.trim().is_empty() => Ok(title.to_string()),
        _ => Err("--goal needs a nonempty objective"),
    }
}

fn parse_goal_budget(value: Option<&str>) -> Result<u64, &'static str> {
    let message = "--goal-budget needs a positive token count";
    let Some(raw) = value else {
        return Err(message);
    };
    let budget = raw.parse::<u64>().map_err(|_| message)?;
    if budget == 0 {
        return Err(message);
    }
    Ok(budget)
}
