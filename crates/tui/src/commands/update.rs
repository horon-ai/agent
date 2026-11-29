//! `/update`: install the newest release without leaving the client.
//!
//! The client runs `horon-agent update`, the same command a terminal would,
//! on a worker thread so the interface keeps drawing while it downloads. That
//! command installs the new binaries and asks the background server to reload
//! onto them once no session is running a turn, so the turn on screen is
//! never cut short. When the server does reload, its socket closes for the
//! handoff and the bridge reconnects to this same session by itself.
//!
//! This client is the one binary an update cannot swap underneath itself: it
//! keeps running the version it started as, and the result says so.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex, MutexGuard};

use crate::app::App;

/// Most output lines the transcript keeps from one update.
const MAX_LINES: usize = 20;

/// The one update that may be running, and its result once it ended.
#[derive(Default)]
struct State {
    running: bool,
    done: Option<Outcome>,
}

/// What one `horon-agent update` run reported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Outcome {
    pub ok: bool,
    pub lines: Vec<String>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));

fn state() -> MutexGuard<'static, State> {
    match STATE.lock() {
        Ok(state) => state,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// The agent binary the update runs: the one installed beside this client,
/// or the name on `PATH` when there is none.
fn agent_binary(current_exe: Option<&Path>) -> PathBuf {
    let name = format!("horon-agent{}", std::env::consts::EXE_SUFFIX);
    current_exe
        .and_then(Path::parent)
        .map(|directory| directory.join(&name))
        .filter(|candidate| candidate.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

/// The lines worth keeping from what the update printed.
///
/// The command centres its lines for a terminal and redraws a progress bar on
/// one line, so the padding goes and only the last progress state stays.
pub(crate) fn summarize(stdout: &str, stderr: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in stdout.lines().chain(stderr.lines()) {
        let line = raw.rsplit('\r').next().unwrap_or(raw).trim();
        if line.is_empty() {
            continue;
        }
        // A progress bar repeats the label it started with; keep the newest.
        let bar = line.contains('[') && line.contains(']') && line.contains('%');
        if bar
            && lines
                .last()
                .is_some_and(|last| last.contains('%') && last.contains('['))
        {
            lines.pop();
        }
        lines.push(line.to_string());
    }
    if lines.len() > MAX_LINES {
        lines.drain(..lines.len() - MAX_LINES);
    }
    lines
}

fn run(binary: &Path) -> Outcome {
    let output = Command::new(binary)
        .arg("update")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    match output {
        Ok(output) => Outcome {
            ok: output.status.success(),
            lines: summarize(
                &String::from_utf8_lossy(&output.stdout),
                &String::from_utf8_lossy(&output.stderr),
            ),
        },
        Err(error) => Outcome {
            ok: false,
            lines: vec![format!("could not start {}: {error}", binary.display())],
        },
    }
}

/// Collect a finished update, for the event loop.
pub(crate) fn drain(app: &mut App) -> bool {
    let Some(outcome) = state().done.take() else {
        return false;
    };
    app.finish_update(outcome);
    true
}

impl App {
    /// `/update`: start the update unless one is already running.
    pub(crate) fn run_update(&mut self) {
        {
            let mut state = state();
            if state.running {
                drop(state);
                self.warn("update: an update is already running; wait for it to finish");
                return;
            }
            state.running = true;
        }
        let binary = match std::env::current_exe() {
            Ok(exe) => agent_binary(Some(&exe)),
            Err(error) => {
                self.warn(format!(
                    "update: could not locate this client ({error}); using horon-agent from PATH"
                ));
                agent_binary(None)
            }
        };
        self.transcript.push_live_notice(format!(
            "update: checking for a new release with {} update; sessions keep running",
            binary.display()
        ));
        let spawned = std::thread::Builder::new()
            .name("horon-tui-update".to_string())
            .spawn(move || {
                let outcome = run(&binary);
                let mut state = state();
                state.running = false;
                state.done = Some(outcome);
            });
        if let Err(error) = spawned {
            state().running = false;
            self.warn(format!("update: could not start the update: {error}"));
        }
    }

    /// Draw what the update reported.
    pub(crate) fn finish_update(&mut self, outcome: Outcome) {
        let body = outcome.lines.join("\n");
        if outcome.ok {
            self.transcript.push_live_notice(format!(
                "update finished:\n{body}\nThis client keeps its current version until you restart horon-tui."
            ));
        } else if body.is_empty() {
            self.warn("update failed and printed nothing; see ~/.horon/logs");
        } else {
            self.warn(format!("update failed:\n{body}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_output_drops_centering_and_keeps_only_the_last_progress_state() {
        let stdout = "      Checking GitHub for latest release...\n\
                      v1 [##        ] 20%\n\
                      v1 [##########] 100%\n\
                      \n\
                      \u{2705} Updated to v1   \n";
        assert_eq!(
            summarize(stdout, ""),
            vec![
                "Checking GitHub for latest release...".to_string(),
                "v1 [##########] 100%".to_string(),
                "\u{2705} Updated to v1".to_string(),
            ]
        );
    }

    #[test]
    fn update_output_keeps_the_error_and_caps_the_length() {
        let stdout: String = (0..40).map(|n| format!("line {n}\n")).collect();
        let lines = summarize(&stdout, "Error: Update check failed: offline\n");
        assert_eq!(lines.len(), MAX_LINES);
        assert_eq!(
            lines.last().map(String::as_str),
            Some("Error: Update check failed: offline")
        );
    }

    #[test]
    fn update_runs_the_agent_installed_beside_the_client() {
        let directory = tempfile::tempdir().expect("tempdir");
        let name = format!("horon-agent{}", std::env::consts::EXE_SUFFIX);
        let client = directory.path().join("horon-tui");
        assert_eq!(
            agent_binary(Some(&client)),
            PathBuf::from(&name),
            "no sibling falls back to PATH"
        );
        std::fs::write(directory.path().join(&name), b"").expect("sibling");
        assert_eq!(agent_binary(Some(&client)), directory.path().join(&name));
    }
}
