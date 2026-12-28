//! Hand the bare `horon` command over to the interactive client.
//!
//! `horon` with no subcommand used to end at "the interactive client is
//! unavailable in this headless build" once the server was up. The interactive
//! client is now a separate binary (`horon-tui`) that speaks the harness API, so
//! a terminal launch replaces this process with that sibling instead of stopping
//! at the message. A pipe, a disabled switch, or a missing sibling keeps the
//! headless path and its message, which is what scripts and CI rely on.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};

/// Set to any value to keep the headless path on a terminal.
pub(crate) const DISABLE_ENV: &str = "HORON_NO_TUI";

/// File name of the interactive client shipped beside this binary.
const SIBLING_STEM: &str = "horon-tui";

/// One line telling an operator how to get the interactive client.
///
/// Only [`HeadlessReason::MissingSibling`] is answered by installing: the other
/// two reasons happen with the client already in place, and naming an install
/// there told the operator to fix something that was not broken.
pub(crate) const INSTALL_HINT: &str =
    "install `horon-tui` next to this binary (`horon install-release`) for the interactive client";

/// What the bare command should do after the server is up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Handoff {
    /// Replace this process with the client at this path.
    Exec(PathBuf),
    /// Keep this process and explain why the client was not started.
    Headless(HeadlessReason),
}

/// Why the interactive client was not started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HeadlessReason {
    /// stdin or stdout is a pipe, a file, or a closed stream.
    NotATerminal,
    /// [`DISABLE_ENV`] is set.
    DisabledByEnv,
    /// No `horon-tui` next to the running binary.
    MissingSibling,
}

impl HeadlessReason {
    /// The condition, phrased for the operator.
    pub(crate) fn detail(self) -> &'static str {
        match self {
            Self::NotATerminal => "stdin and stdout are not both terminals",
            Self::DisabledByEnv => "HORON_NO_TUI is set",
            Self::MissingSibling => "no horon-tui beside this binary",
        }
    }

    /// What restores the handoff for this reason, phrased for the operator.
    ///
    /// Only a missing client is answered by installing one. A pipe and the
    /// environment switch happen with the client already installed, so their
    /// remedy names the condition's own switch instead: an install instruction
    /// there reads as "the install is broken" when it is not.
    pub(crate) fn remedy(self) -> &'static str {
        match self {
            Self::NotATerminal => "run it on a terminal instead of a pipe or file",
            Self::DisabledByEnv => "unset `HORON_NO_TUI` to use the interactive client",
            Self::MissingSibling => INSTALL_HINT,
        }
    }
}

/// The decision on its own, without reading the process's terminal or
/// environment, so every condition is testable.
pub(crate) fn decide(
    stdin_is_terminal: bool,
    stdout_is_terminal: bool,
    disabled_by_env: bool,
    sibling: Option<&Path>,
) -> Handoff {
    if !stdin_is_terminal || !stdout_is_terminal {
        return Handoff::Headless(HeadlessReason::NotATerminal);
    }
    if disabled_by_env {
        return Handoff::Headless(HeadlessReason::DisabledByEnv);
    }
    match sibling {
        Some(sibling) => Handoff::Exec(sibling.to_path_buf()),
        None => Handoff::Headless(HeadlessReason::MissingSibling),
    }
}

/// The decision for this process: its own terminal state, environment, and
/// sibling binary.
pub(crate) fn decide_for_process() -> Handoff {
    let stdin_is_terminal = std::io::stdin().is_terminal();
    let stdout_is_terminal = std::io::stdout().is_terminal();
    if !stdin_is_terminal || !stdout_is_terminal {
        return Handoff::Headless(HeadlessReason::NotATerminal);
    }
    if std::env::var_os(DISABLE_ENV).is_some() {
        return Handoff::Headless(HeadlessReason::DisabledByEnv);
    }
    decide(true, true, false, locate_tui().as_deref())
}

/// The interactive client this process hands over to.
///
/// The sibling of the running binary comes first, at its raw path and then at
/// its real location (macOS reports a symlinked launcher unresolved). A build
/// that has no sibling, such as a repo build in `target/debug` or a version
/// directory a source install left without one, falls back to the client of
/// the installed `current` and `stable` channels and then to the `horon-tui`
/// on `PATH`, so bare `horon` still opens the client.
pub(crate) fn locate_tui() -> Option<PathBuf> {
    let beside = match std::env::current_exe() {
        Ok(exe) => sibling_tui(Some(&exe)).or_else(|| match std::fs::canonicalize(&exe) {
            Ok(real) => sibling_tui(Some(&real)),
            Err(error) => {
                crate::logging::info(&format!("tui handoff: cannot resolve {}: {error}", exe.display()));
                None
            }
        }),
        Err(error) => {
            crate::logging::info(&format!("tui handoff: cannot resolve current_exe: {error}"));
            None
        }
    };
    beside
        .or_else(installed_tui)
        .or_else(|| tui_on_path(std::env::var_os("PATH").as_deref()))
}

/// The client beside the binary an installed channel points at.
fn installed_tui() -> Option<PathBuf> {
    fn channel_tui<E>(channel: Result<PathBuf, E>) -> Option<PathBuf> {
        match channel.map(std::fs::canonicalize) {
            Ok(Ok(real)) => sibling_tui(Some(&real)),
            // An unset or dangling channel has no client to offer.
            Ok(Err(_)) | Err(_) => None,
        }
    }

    channel_tui(crate::build::current_binary_path()).or_else(|| channel_tui(crate::build::stable_binary_path()))
}

/// The first `horon-tui` file in the directories of `path`.
pub(crate) fn tui_on_path(path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let name = format!("{SIBLING_STEM}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(path?)
        .filter(|directory| directory.is_absolute())
        .map(|directory| directory.join(&name))
        .find(|candidate| candidate.is_file())
}

/// Path of the interactive client beside `current_exe`, when one is installed.
pub(crate) fn sibling_tui(current_exe: Option<&Path>) -> Option<PathBuf> {
    let directory = current_exe?.parent()?;
    let candidate = directory.join(format!("{SIBLING_STEM}{}", std::env::consts::EXE_SUFFIX));
    candidate.is_file().then_some(candidate)
}

/// What the bare command's flags ask of the client it starts.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ClientLaunch<'a> {
    pub(crate) resume: Option<&'a str>,
    pub(crate) goal: Option<(&'a str, u64)>,
    pub(crate) add_dirs: &'a [String],
    pub(crate) plan: bool,
    pub(crate) language: Option<crate::config::LanguageSetting>,
    pub(crate) timezone: Option<crate::config::TimezoneSetting>,
    pub(crate) model_preset: Option<&'a str>,
    /// The model the session has to be switched to, when neither a daemon this
    /// launch started nor a new session brings it.
    pub(crate) model: Option<&'a str>,
}

impl<'a> From<&'a super::args::Args> for ClientLaunch<'a> {
    fn from(args: &'a super::args::Args) -> Self {
        Self {
            resume: args.resume.as_deref(),
            goal: args.goal.as_deref().zip(args.goal_budget),
            add_dirs: &args.add_dir,
            plan: args.plan,
            language: args.language,
            timezone: args.timezone,
            model_preset: args.launch.model_preset.as_deref(),
            model: None,
        }
    }
}

/// Act on the decision: start the client, or fail with the headless sentence.
pub(crate) fn run(handoff: Handoff, launch: ClientLaunch<'_>) -> anyhow::Result<()> {
    match handoff {
        Handoff::Exec(sibling) => {
            let cwd =
                std::env::current_dir().map_err(|error| anyhow::anyhow!("working directory unreadable: {error}"))?;
            hand_off(&sibling, Some(cwd.as_path()), launch)
        }
        Handoff::Headless(reason) => anyhow::bail!("{}", headless_message(reason)),
    }
}

/// The sentence a headless launch ends with.
///
/// The condition, the one remedy that answers it, and the headless fallback, in
/// an order scripts can match on: the condition text is unchanged from when the
/// install hint was appended to every reason, and only [`HeadlessReason::MissingSibling`]
/// still names an install.
fn headless_message(reason: HeadlessReason) -> String {
    format!(
        "the interactive client is unavailable in this headless build ({}); {}; use `horon serve` or `horon run`",
        reason.detail(),
        reason.remedy()
    )
}

/// The arguments the client is started with.
///
/// A resumed session is passed as `--session <id>`, which is the client's
/// "attach to this session" spelling; without it the client would open a fresh
/// session and the resumed one would be left behind. A bare `--resume` (an
/// empty id) is passed as the client's own `--resume`, which opens the list of
/// this directory's stored sessions to pick from. The daemon socket is not
/// passed: it is already exported as `HORON_AGENT_SOCKET`, and the client
/// resolves the harness API socket itself.
fn client_args(cwd: Option<&Path>, launch: ClientLaunch<'_>) -> Vec<std::ffi::OsString> {
    let ClientLaunch {
        resume,
        goal,
        add_dirs,
        plan,
        language,
        timezone,
        model_preset,
        model,
    } = launch;
    let mut args = Vec::new();
    match resume {
        Some("") => args.push(std::ffi::OsString::from("--resume")),
        Some(resume) => {
            args.push(std::ffi::OsString::from("--session"));
            args.push(std::ffi::OsString::from(resume));
        }
        None => {}
    }
    if let Some(cwd) = cwd {
        args.push(std::ffi::OsString::from("--cwd"));
        args.push(cwd.as_os_str().to_owned());
    }
    if let Some((title, budget)) = goal {
        args.extend([
            "--goal".into(),
            title.into(),
            "--goal-budget".into(),
            budget.to_string().into(),
        ]);
    }
    for directory in add_dirs {
        args.push("--add-dir".into());
        args.push(directory.into());
    }
    if plan {
        args.push("--plan".into());
    }
    if let Some(language) = language {
        args.push("--language".into());
        args.push(language.as_str().into());
    }
    if let Some(timezone) = timezone {
        args.push("--timezone".into());
        args.push(timezone.as_str().into());
    }
    if let Some(model_preset) = model_preset {
        args.push("--model-preset".into());
        args.push(model_preset.into());
    }
    if let Some(model) = model {
        args.push("--model".into());
        args.push(model.into());
    }
    args
}

/// Replace this process with the interactive client and return only if that
/// failed.
fn hand_off(sibling: &Path, cwd: Option<&Path>, launch: ClientLaunch<'_>) -> anyhow::Result<()> {
    let mut command = std::process::Command::new(sibling);
    command.args(client_args(cwd, launch));
    let error = horon_agent_platform::replace_process(&mut command);
    Err(anyhow::anyhow!(
        "could not start the interactive client {}: {error}",
        sibling.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resumed_session_is_passed_as_the_session_flag() {
        let cwd = Path::new("/work/project");
        assert_eq!(
            client_args(
                Some(cwd),
                ClientLaunch {
                    resume: Some("sess-42"),
                    model_preset: Some("focus"),
                    model: Some("claude:opus"),
                    ..ClientLaunch::default()
                }
            ),
            vec![
                std::ffi::OsString::from("--session"),
                std::ffi::OsString::from("sess-42"),
                std::ffi::OsString::from("--cwd"),
                std::ffi::OsString::from("/work/project"),
                std::ffi::OsString::from("--model-preset"),
                std::ffi::OsString::from("focus"),
                std::ffi::OsString::from("--model"),
                std::ffi::OsString::from("claude:opus"),
            ]
        );
    }
}
