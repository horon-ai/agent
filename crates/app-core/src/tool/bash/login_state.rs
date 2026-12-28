//! What the user's login files set up, read once for the commands of a daemon.
//!
//! A daemon that launchd or a desktop app started has a `PATH` that finds
//! nothing the user installed, so its commands need what `~/.bash_profile` and
//! the system's own files leave behind. A login shell for every command reads
//! those files every time, which costs more than most commands. Here one login
//! shell reports what it ended up with, and a command starts from that report.
//!
//! The report is compared with that of a plain shell, so only what the login
//! files changed is passed on: exported variables in the command's environment,
//! everything else (functions, aliases, options) in a file that bash reads first
//! because `BASH_ENV` names it. The command's own text stays as it was given.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context as _, Result};
use tokio::process::Command as TokioCommand;
use tokio::sync::Mutex;

/// How long a report is used although none of [`login_files`] changed. A file
/// that they read themselves is not watched.
const USED_FOR: Duration = Duration::from_secs(10 * 60);

/// How long the login files may take.
const READ_LIMIT: Duration = Duration::from_secs(10);

const REPORT: &str = include_str!("login_report.bash");
const MARK: &[u8] = b"\0HORON_AGENT_LOGIN\0";

/// Variables every shell sets for itself.
const PER_SHELL: [&str; 4] = ["PWD", "OLDPWD", "SHLVL", "_"];

/// What a command gets that the daemon itself does not have.
#[derive(Debug, Default)]
pub(super) struct LoginState {
    set: Vec<(String, String)>,
    unset: Vec<String>,
    /// Read by bash before the command, when more than variables changed.
    startup_file: Option<PathBuf>,
}

impl LoginState {
    /// Start `shell` with this state. The caller's own variables come after it.
    pub(super) fn apply(&self, shell: &mut StdCommand) {
        for name in &self.unset {
            shell.env_remove(name);
        }
        shell.envs(self.set.iter().map(|(name, value)| (name, value)));
        if let Some(file) = &self.startup_file {
            shell.env("BASH_ENV", file);
        }
    }
}

struct Known {
    /// `None` when the login files could not be read.
    state: Option<Arc<LoginState>>,
    files: Vec<(SystemTime, u64)>,
    read_at: Instant,
}

/// Held while the files are read, so commands that start together wait for one
/// report instead of making their own.
static KNOWN: Mutex<Option<Known>> = Mutex::const_new(None);

/// The state for a command of this process.
///
/// `None` leaves a command with the environment of the process: in a one-shot
/// run, which has the caller's, where the shell is not bash, and when the login
/// files fail.
pub(super) async fn current() -> Option<Arc<LoginState>> {
    if !crate::server::reload::process_reloads_in_place() || !horon_agent_platform::term::shell_is_posix() {
        return None;
    }
    let mut known = KNOWN.lock().await;
    let files = stamps(&login_files());
    if let Some(known) = known.as_ref()
        && known.files == files
        && known.read_at.elapsed() < USED_FOR
    {
        return known.state.clone();
    }
    let started = Instant::now();
    let state = match read_for_this_process().await {
        Ok(state) => {
            crate::logging::info(&format!(
                "[TIMING] login_state: variables={}, startup_file={}, total={}ms",
                state.set.len() + state.unset.len(),
                state.startup_file.is_some(),
                started.elapsed().as_millis()
            ));
            Some(Arc::new(state))
        }
        Err(error) => {
            crate::logging::warn(&format!(
                "[bash] the login files could not be read, so commands start without them: {error:#}"
            ));
            None
        }
    };
    *known = Some(Known {
        state: state.clone(),
        files,
        read_at: Instant::now(),
    });
    state
}

async fn read_for_this_process() -> Result<LoginState> {
    // Not in a temporary folder: a sandboxed command may write there, and every
    // later command runs this file.
    let file = crate::storage::horon_agent_dir()?
        .join("state")
        .join("login-shell.bash");
    read(&[], &file).await
}

/// Read the login files with `given` on top of this process's environment.
async fn read(given: &[(&str, &str)], startup_file: &Path) -> Result<LoginState> {
    let (login, plain) = tokio::try_join!(report("-lc", given), report("-c", given))?;
    let set = login
        .exported
        .iter()
        .filter(|(name, value)| plain.exported.get(*name) != Some(value) && !PER_SHELL.contains(&name.as_str()))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    let unset = plain
        .exported
        .keys()
        .filter(|name| !login.exported.contains_key(*name) && !PER_SHELL.contains(&name.as_str()))
        .cloned()
        .collect();
    let already: HashSet<&String> = plain.shell.iter().collect();
    let changed: Vec<&str> = login
        .shell
        .iter()
        .filter(|line| !already.contains(line) && line.as_str() != "shopt -s login_shell")
        .map(String::as_str)
        .collect();
    let mut state = LoginState {
        set,
        unset,
        startup_file: None,
    };
    if !changed.is_empty() {
        // The variable was for this file alone; scripts the command starts must
        // not read it, only what the user's own setting named.
        let first = match login.exported.get("BASH_ENV") {
            Some(own) => format!(
                "export BASH_ENV='{}'\n[ ! -r \"$BASH_ENV\" ] || . \"$BASH_ENV\"\n",
                own.replace('\'', r"'\''")
            ),
            None => "unset BASH_ENV\n".to_string(),
        };
        let text = format!("{first}{}\n", changed.join("\n"));
        if !std::fs::read(startup_file).is_ok_and(|written| written == text.as_bytes()) {
            crate::storage::write_text_secret(startup_file, &text).context("the startup file could not be written")?;
        }
        state.startup_file = Some(startup_file.to_path_buf());
    }
    Ok(state)
}

#[derive(Default)]
struct Report {
    exported: HashMap<String, String>,
    /// Lines that recreate what only the shell itself knows.
    shell: Vec<String>,
}

async fn report(flag: &str, given: &[(&str, &str)]) -> Result<Report> {
    let mut shell = StdCommand::new("bash");
    shell
        .args([flag, REPORT])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .current_dir("/")
        .envs(given.iter().copied());
    horon_agent_platform::process::isolate_process_group(&mut shell);
    let mut shell = TokioCommand::from(shell);
    shell.kill_on_drop(true);
    let shell = shell.spawn().context("bash did not start")?;
    // A helper that the login files leave running does not hold the report up.
    let output = crate::hooks::exchange_with_timeout(shell, &[], READ_LIMIT)
        .await
        .context("their output could not be read")?
        .with_context(|| format!("they did not finish within {} seconds", READ_LIMIT.as_secs()))?;
    parse(&output.stdout).context("bash ended before it had reported")
}

/// The report in `output`, after whatever the login files printed themselves.
fn parse(output: &[u8]) -> Option<Report> {
    let start = output.windows(MARK.len()).position(|part| part == MARK)? + MARK.len();
    let records: Vec<&[u8]> = output[start..].split(|byte| *byte == 0).collect();
    let end = records.iter().position(|record| *record == b"Z")?;
    let mut report = Report::default();
    for record in &records[..end] {
        // A value that is not text stays as the daemon itself has it.
        let Ok(record) = std::str::from_utf8(record) else {
            continue;
        };
        if let Some((name, value)) = record.strip_prefix('E').and_then(|entry| entry.split_once('=')) {
            report.exported.insert(name.to_string(), value.to_string());
        } else if let Some(line) = record
            .strip_prefix('S')
            .map(str::trim_end)
            .filter(|line| !line.is_empty())
        {
            report.shell.push(line.to_string());
        }
    }
    Some(report)
}

/// The files whose change is noticed at the next command.
fn login_files() -> Vec<PathBuf> {
    let system = ["profile", "profile.d", "bash.bashrc", "paths", "paths.d"];
    let own = [".bash_profile", ".bash_login", ".profile", ".bashrc"];
    let home = std::env::var_os("HOME").map(PathBuf::from);
    system
        .iter()
        .map(|name| Path::new("/etc").join(name))
        .chain(home.iter().flat_map(|home| own.map(|name| home.join(name))))
        .collect()
}

/// When each file changed last, and its size.
fn stamps(files: &[PathBuf]) -> Vec<(SystemTime, u64)> {
    files
        .iter()
        .map(|file| {
            // A missing file is the usual case, and its appearance a change.
            std::fs::metadata(file)
                .and_then(|facts| Ok((facts.modified()?, facts.len())))
                .unwrap_or((SystemTime::UNIX_EPOCH, 0))
        })
        .collect()
}

#[cfg(test)]
#[path = "login_state_tests.rs"]
mod tests;
