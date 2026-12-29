//! Runtime startup and private horon-agent instances.
//!
//! [`ensure_runtime`] attaches applications to the user's shared runtime.
//! [`launch_instance`] instead creates an isolated runtime directory and state
//! home which the returned owner tears down on drop.

use crate::errors::{Error, ErrorKind, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const CREDENTIAL_FILES: &[&str] = &[
    "auth.json",
    "openai-auth.json",
    "antigravity_oauth.json",
    "gemini_oauth.json",
    "config.toml",
];

const EXTERNAL_CREDENTIAL_FILES: &[&str] = &[
    ".claude/.credentials.json",
    ".codex/auth.json",
    ".gemini/oauth_creds.json",
    ".cursor/auth.json",
    ".config/cursor/auth.json",
    "AppData/Roaming/Cursor/auth.json",
    ".config/Cursor/User/globalStorage/state.vscdb",
    ".config/cursor/User/globalStorage/state.vscdb",
    "Library/Application Support/Cursor/User/globalStorage/state.vscdb",
    "Library/Application Support/cursor/User/globalStorage/state.vscdb",
    "AppData/Roaming/Cursor/User/globalStorage/state.vscdb",
    "AppData/Roaming/cursor/User/globalStorage/state.vscdb",
    ".config/github-copilot/hosts.json",
    ".config/github-copilot/apps.json",
    ".copilot/config.json",
    ".hermes/auth.json",
    ".pi/agent/auth.json",
    ".openclaw/agent/auth.json",
    ".openclaw/credentials/oauth.json",
    ".local/share/opencode/auth.json",
];

/// Operator ownership mode for autonomous wake requests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WakeMode {
    #[default]
    Internal,
    External,
}

impl WakeMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::External => "external",
        }
    }
}

/// Options for starting a private horon-agent instance.
/// Where a user whose machine lacks the binary is sent. The message that carries
/// it is the only install pointer they see, so it names a host that resolves:
/// `horon-agent.sh` does not.
const INSTALL_URL: &str = "https://agent.horon.ai/install/";

pub struct LaunchOptions {
    /// State directory for the instance. A temporary, drop-cleaned directory is
    /// used when omitted; an explicit directory is persistent.
    pub horon_agent_home: Option<PathBuf>,
    /// Runtime directory for both daemon sockets. Defaults to `<home>/run`.
    ///
    /// A hosted instance overrides it so sockets stay off the home volume and
    /// on a short path under the platform's Unix-socket limit.
    pub runtime_dir: Option<PathBuf>,
    /// Working directory inherited by sessions created in the instance.
    pub working_dir: Option<PathBuf>,
    /// Share the user's provider login files. Enabled by default.
    pub inherit_logins: bool,
    /// horon-agent executable. Defaults to `horon-agent` on `$PATH`.
    pub binary: Option<PathBuf>,
    /// Extra environment variables for the private instance.
    pub env: HashMap<OsString, OsString>,
    /// Default model for spawned swarm workers, unless overridden per spawn.
    /// `inherit` defaults to the coordinator's model and auth route.
    /// This is applied as the operator-level
    /// `HORON_AGENT_SWARM_MODEL` override and takes precedence over `env`.
    pub swarm_model: Option<String>,
    /// Who executes autonomous wake requests. Applied as the operator-level
    /// `HORON_AGENT_WAKE_MODE` override and takes precedence over `env`.
    pub wake_mode: Option<WakeMode>,
    /// How long to wait for the API socket to accept connections.
    pub startup_timeout: Duration,
    /// Forward the bridge's stderr instead of capturing it for startup errors.
    pub inherit_stderr: bool,
    /// Maximum time spent removing a temporary home which is still being
    /// written by background work.
    pub cleanup_timeout: Duration,
    /// Client identity used by [`crate::HoronAgentClient::launch`].
    pub client_name: String,
    /// Request timeout used by [`crate::HoronAgentClient::launch`].
    pub request_timeout: Option<Duration>,
    /// Socket override used only by [`ensure_runtime`]. Kept here for backwards
    /// compatibility with the original shared-runtime launcher.
    pub api_socket: Option<PathBuf>,
    /// Shared-runtime startup timeout used only by [`ensure_runtime`].
    ///
    /// This retains the original Rust SDK field while `startup_timeout` matches
    /// private-instance launch terminology.
    pub start_timeout: Duration,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        Self {
            horon_agent_home: None,
            runtime_dir: None,
            working_dir: None,
            inherit_logins: true,
            binary: None,
            env: HashMap::new(),
            swarm_model: None,
            wake_mode: None,
            startup_timeout: Duration::from_secs(30),
            inherit_stderr: false,
            cleanup_timeout: Duration::from_secs(30),
            client_name: concat!("horon-agent-sdk-rs/", env!("CARGO_PKG_VERSION")).to_string(),
            request_timeout: Some(Duration::from_secs(30)),
            api_socket: None,
            start_timeout: Duration::from_secs(30),
        }
    }
}

/// A running private instance. Dropping it stops both bridge and daemon, then
/// removes an SDK-created temporary home. Caller-supplied homes are preserved.
pub struct LaunchedInstance {
    pub socket_path: PathBuf,
    pub horon_agent_home: PathBuf,
    runtime_dir: PathBuf,
    child: Mutex<Option<Child>>,
    ephemeral: bool,
    cleanup_timeout: Duration,
    stopped: AtomicBool,
}

impl LaunchedInstance {
    fn shutdown(&self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }

        stop_instance_daemon(&self.horon_agent_home, &self.runtime_dir);
        if let Ok(mut slot) = self.child.lock()
            && let Some(mut child) = slot.take()
        {
            horon_agent_platform::process::terminate_child(&mut child);
        }
        if self.ephemeral {
            remove_ephemeral_home(&self.horon_agent_home, self.cleanup_timeout);
        }
    }
}

impl Drop for LaunchedInstance {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Start an isolated daemon and API bridge and return once its socket accepts.
/// The instance runs the launching binary and never auto-updates, so it stays on that horon-agent version.
pub fn launch_instance(options: &LaunchOptions) -> Result<LaunchedInstance> {
    let ephemeral = options.horon_agent_home.is_none();
    let horon_agent_home = match &options.horon_agent_home {
        Some(path) => {
            fs::create_dir_all(path).map_err(launch_io)?;
            path.clone()
        }
        None => tempfile::Builder::new()
            .prefix(INSTANCE_PREFIX)
            .tempdir_in(instance_root(std::env::temp_dir()))
            .map_err(launch_io)?
            .keep(),
    };
    set_owner_only_dir(&horon_agent_home)?;

    let runtime_dir = match &options.runtime_dir {
        Some(path) => {
            fs::create_dir_all(path).map_err(launch_io)?;
            path.clone()
        }
        None => horon_agent_home.join("run"),
    };
    fs::create_dir_all(&runtime_dir).map_err(launch_io)?;
    set_owner_only_dir(&runtime_dir)?;
    let socket_path = runtime_dir.join("horon-agent-api.sock");
    for stale in [
        "horon-agent-api.sock",
        "horon-agent.sock",
        "horon-agent-debug.sock",
        "horon-agent.sock.hash",
    ] {
        let _ = fs::remove_file(runtime_dir.join(stale));
    }

    let cleanup_on_error = || {
        if ephemeral {
            remove_ephemeral_home(&horon_agent_home, Duration::ZERO);
        }
    };
    if options.inherit_logins
        && let Err(error) = inherit_credentials(&user_horon_agent_home(), &horon_agent_home)
    {
        cleanup_on_error();
        return Err(error);
    }

    // A caller-supplied home may already register a daemon for this runtime
    // directory. Record it so a failed launch never stops a daemon it did not start.
    let registered_before = registered_daemon_pid(&horon_agent_home, &runtime_dir);

    let binary = options.binary.clone().unwrap_or_else(|| PathBuf::from("horon-agent"));
    let mut command = Command::new(&binary);
    horon_agent_platform::process::hide_console_window(&mut command);
    command
        // `--no-update` turns off the bridge's own background update check, which
        // also runs for source builds.
        .args([
            OsStr::new("--no-update"),
            OsStr::new("api-bridge"),
            OsStr::new("--api-socket"),
        ])
        .arg(&socket_path)
        .current_dir(
            options
                .working_dir
                .as_deref()
                .unwrap_or_else(|| Path::new(".")),
        )
        .env("HORON_HOME", &horon_agent_home)
        .env("HORON_AGENT_RUNTIME_DIR", &runtime_dir)
        .env("HORON_AGENT_API_SOCKET", &socket_path)
        .env("HORON_AGENT_SOCKET", runtime_dir.join("horon-agent.sock"))
        // An empty private home always looks out of date, so the release updater
        // would replace and restart the runtime mid-session: the client's turn fails
        // and the restarted server is orphaned. The variable is inherited by every
        // horon-agent process the instance spawns (argv is not), so it keeps the release
        // auto-installer off in those too. The shared runtime still updates.
        .env("HORON_AGENT_NO_AUTO_UPDATE", "1")
        .envs(options.env.iter())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(if options.inherit_stderr {
            Stdio::inherit()
        } else {
            Stdio::piped()
        });
    if let Some(swarm_model) = options.swarm_model.as_deref() {
        command.env("HORON_AGENT_SWARM_MODEL", swarm_model);
    }
    if let Some(wake_mode) = options.wake_mode {
        command.env("HORON_AGENT_WAKE_MODE", wake_mode.as_str());
    }

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(cause) => {
            cleanup_on_error();
            let message = if cause.kind() == std::io::ErrorKind::NotFound {
                format!(
                    "could not run `{}`: horon-agent is not installed, or not on PATH. \
                     Install it from {INSTALL_URL}, or pass `binary` with its full path.",
                    binary.display()
                )
            } else {
                format!("could not run `{}`: {cause}", binary.display())
            };
            return Err(Error::new(ErrorKind::HoronAgentNotFound, message));
        }
    };
    let stderr = std::sync::Arc::new(Mutex::new(String::new()));
    let mut stderr_reader = child.stderr.take().map(|mut pipe| {
        let stderr = std::sync::Arc::clone(&stderr);
        std::thread::spawn(move || {
            let mut chunk = [0_u8; 1024];
            while let Ok(count) = pipe.read(&mut chunk) {
                if count == 0 {
                    break;
                }
                if let Ok(mut captured) = stderr.lock() {
                    captured.push_str(&String::from_utf8_lossy(&chunk[..count]));
                    if captured.len() > 4000 {
                        let mut keep_from = captured.len() - 4000;
                        while !captured.is_char_boundary(keep_from) {
                            keep_from += 1;
                        }
                        captured.drain(..keep_from);
                    }
                }
            }
        })
    });

    let deadline = Instant::now() + options.startup_timeout;
    while Instant::now() < deadline {
        if socket_accepts(&socket_path) {
            return Ok(LaunchedInstance {
                socket_path,
                horon_agent_home,
                runtime_dir,
                child: Mutex::new(Some(child)),
                ephemeral,
                cleanup_timeout: options.cleanup_timeout,
                stopped: AtomicBool::new(false),
            });
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                // The daemon is a separate process the bridge spawned, so the bridge
                // exiting does not stop it. Stop it before joining stderr: a daemon
                // that inherited the pipe would keep the reader blocked.
                stop_daemon_started_by_failed_launch(&horon_agent_home, &runtime_dir, registered_before);
                if let Some(reader) = stderr_reader.take() {
                    let _ = reader.join();
                }
                let stderr = stderr.lock().map(|value| value.clone()).unwrap_or_default();
                cleanup_on_error();
                return Err(Error::new(
                    ErrorKind::StartupFailed,
                    format!("horon-agent exited during startup ({status}){}", stderr_suffix(&stderr)),
                ));
            }
            Ok(None) => {}
            Err(cause) => {
                stop_daemon_started_by_failed_launch(&horon_agent_home, &runtime_dir, registered_before);
                horon_agent_platform::process::terminate_child(&mut child);
                cleanup_on_error();
                return Err(Error::new(ErrorKind::StartupFailed, cause.to_string()));
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    stop_daemon_started_by_failed_launch(&horon_agent_home, &runtime_dir, registered_before);
    horon_agent_platform::process::terminate_child(&mut child);
    if let Some(reader) = stderr_reader.take() {
        let _ = reader.join();
    }
    let stderr = stderr.lock().map(|value| value.clone()).unwrap_or_default();
    cleanup_on_error();
    Err(Error::new(
        ErrorKind::StartupTimeout,
        format!(
            "horon-agent did not create its API socket at {} within {:?}{}",
            socket_path.display(),
            options.startup_timeout,
            stderr_suffix(&stderr)
        ),
    ))
}

/// Resolve the user's normal horon-agent home before a private instance overrides it.
pub fn user_horon_agent_home() -> PathBuf {
    std::env::var_os("HORON_HOME")
        .filter(|home| !home.to_string_lossy().trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".horon"))
}

/// Share rotating login records with an instance and copy mutable config.
/// Returns the instance-relative paths which were inherited.
pub fn inherit_credentials(from_home: &Path, to_home: &Path) -> Result<Vec<PathBuf>> {
    fs::create_dir_all(to_home).map_err(launch_io)?;
    let metadata = fs::symlink_metadata(to_home).map_err(launch_io)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(Error::new(
            ErrorKind::InvalidInstanceHome,
            format!(
                "instance home must be a real directory, not a link or file: {}",
                to_home.display()
            ),
        ));
    }
    if from_home.exists() && fs::canonicalize(from_home).ok() == fs::canonicalize(to_home).ok() {
        return Err(Error::new(
            ErrorKind::InvalidInstanceHome,
            "instance home must be different from the user's horon-agent home",
        ));
    }

    let mut inherited = Vec::new();
    for name in CREDENTIAL_FILES {
        let source = from_home.join(name);
        if !source.is_file() {
            continue;
        }
        let destination = to_home.join(name);
        if *name == "config.toml" {
            fs::copy(&source, &destination).map_err(launch_io)?;
            set_owner_only_file(&destination)?;
        } else {
            link_credential_file(&source, to_home, Path::new(name))?;
        }
        inherited.push(PathBuf::from(name));
    }

    // Provider env files live in the platform config directory. Link exact
    // files, never the directory, so cleanup cannot traverse into user data.
    if let Ok(entries) = fs::read_dir(user_app_config_dir()) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().ends_with(".env") || !entry.path().is_file() {
                continue;
            }
            let relative = PathBuf::from("config").join("horon-agent").join(&name);
            link_credential_file(&entry.path(), to_home, &relative)?;
            inherited.push(relative);
        }
    }

    let home = home_dir();
    for relative in EXTERNAL_CREDENTIAL_FILES {
        let source = home.join(relative);
        if !source.is_file() {
            continue;
        }
        let instance_relative = PathBuf::from("external").join(relative);
        link_credential_file(&source, to_home, &instance_relative)?;
        inherited.push(instance_relative);
    }

    // OpenClaw's current credential store is per-agent. Enumerate only one
    // agent-id level and only the two filenames its loader recognizes.
    if let Ok(agents) = fs::read_dir(home.join(".openclaw/agents")) {
        for agent in agents.flatten().filter(|entry| entry.path().is_dir()) {
            for name in ["auth-profiles.json", "auth.json"] {
                let relative = PathBuf::from(".openclaw")
                    .join("agents")
                    .join(agent.file_name())
                    .join("agent")
                    .join(name);
                let source = home.join(&relative);
                if source.is_file() {
                    let instance_relative = PathBuf::from("external").join(&relative);
                    link_credential_file(&source, to_home, &instance_relative)?;
                    inherited.push(instance_relative);
                }
            }
        }
    }
    Ok(inherited)
}

fn link_credential_file(source: &Path, root: &Path, relative: &Path) -> Result<()> {
    let parent_relative = relative.parent().unwrap_or_else(|| Path::new(""));
    let parent = ensure_instance_directory(root, parent_relative)?;
    let destination = parent.join(relative.file_name().unwrap_or_default());
    let _ = fs::remove_file(&destination);
    link_file(source, &destination)
}

fn link_file(source: &Path, destination: &Path) -> Result<()> {
    // Preserve rotating credentials rather than silently creating a stale copy.
    // Windows may require Developer Mode or symlink privileges; the adapter
    // reports that error to the caller instead of copying.
    horon_agent_platform::fs::symlink_file(source, destination).map_err(launch_io)
}

fn ensure_instance_directory(root: &Path, relative: &Path) -> Result<PathBuf> {
    if relative.is_absolute()
        || relative
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err(Error::new(
            ErrorKind::InvalidInstanceHome,
            format!("unsafe instance path: {}", relative.display()),
        ));
    }
    let mut current = root.to_path_buf();
    for part in relative.components() {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                fs::remove_file(&current).map_err(launch_io)?;
                fs::create_dir(&current).map_err(launch_io)?;
            }
            Ok(meta) if !meta.is_dir() => {
                return Err(Error::new(
                    ErrorKind::InvalidInstanceHome,
                    format!("instance credential path is not a directory: {}", current.display()),
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&current).map_err(launch_io)?;
            }
            Err(error) => return Err(launch_io(error)),
        }
        set_owner_only_dir(&current)?;
    }
    Ok(current)
}

/// Progress while a shared runtime comes up.
pub type Progress<'a> = dyn Fn(&str) + 'a;

/// Whether anything is listening on a socket path right now.
///
/// A dead owner leaves its Unix socket file behind and nothing removes it, so
/// the path existing proves nothing: a client that trusted it dialled a dead
/// endpoint and reported "no harness answered". The transport probes instead,
/// and on Windows the same name answers from the pipe's own presence probe.
pub fn socket_accepts(path: &Path) -> bool {
    horon_agent_transport::socket_has_listener(path)
}

/// Locate a sibling executable next to our own, falling back to `$PATH`.
fn sibling_exe(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(name)))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

/// Start the user's shared daemon and API bridge if necessary.
pub fn ensure_runtime(options: &LaunchOptions, progress: &Progress<'_>) -> Result<()> {
    let api = options
        .api_socket
        .clone()
        .unwrap_or_else(horon_agent_harness_api::api_socket_path);
    let daemon = horon_agent_harness_api::legacy_socket_path();
    let paired_shared = options.api_socket.is_none() && std::env::var_os("HORON_AGENT_API_SOCKET").is_none();
    let api_ready = socket_accepts(&api);
    if api_ready && (!paired_shared || socket_accepts(&daemon)) {
        return Ok(());
    }
    let horon_agent = options.binary.clone().unwrap_or_else(|| sibling_exe("horon-agent"));
    if !socket_accepts(&daemon) {
        progress("starting horon-agent runtime...");
        // `--socket` is the global daemon-socket selector, so it has to precede
        // the subcommand. Naming it keeps the daemon on the path this function
        // waits on even when the child resolves its own default differently.
        let args = [
            OsString::from("--socket"),
            daemon.as_os_str().to_owned(),
            OsString::from("serve"),
        ];
        start(
            &horon_agent,
            &args,
            &daemon,
            "horon-agent runtime",
            options.start_timeout,
        )?;
    }
    if api_ready {
        return Ok(());
    }
    progress("starting harness API bridge...");
    let standalone_bridge = sibling_exe("horon-agent-harness-api-bridge");
    let standalone = standalone_bridge.is_file().then_some(standalone_bridge.as_path());
    let (bridge, bridge_args) = bridge_launch(&api, &horon_agent, standalone);
    start(&bridge, &bridge_args, &api, "harness API bridge", options.start_timeout)
}

/// Start `program` detached and wait until it answers at `path`.
///
/// One that fails at once ends the wait early. Its output went nowhere, since
/// a client must not hold the pipe of a process that outlives it, so it is run
/// once more for the reason, such as a `config.toml` that does not parse.
fn start(program: &Path, args: &[OsString], path: &Path, what: &str, timeout: Duration) -> Result<()> {
    /// How long another client may take that started the same process first.
    const RIVAL: Duration = Duration::from_millis(500);
    let deadline = Instant::now() + timeout;
    let failed = |text: String| Error::new(ErrorKind::LaunchFailed, text);
    let mut child =
        spawn_detached(program, args).map_err(|error| failed(format!("could not start the {what}: {error}")))?;
    let mut exit = None;
    let arrived = wait_until(timeout, || {
        if socket_accepts(path) {
            return Some(true);
        }
        if exit.is_none()
            && let Ok(Some(status)) = child.try_wait()
            && !status.success()
        {
            exit = Some((status, Instant::now()));
        }
        exit.is_some_and(|(_, at)| at.elapsed() > RIVAL).then_some(false)
    });
    if arrived == Some(true) || socket_accepts(path) {
        return Ok(());
    }
    let Some((status, _)) = exit else {
        return Err(timed_out(path, what));
    };
    match capture_failure_output(program, args, path) {
        FailureCapture::SocketAccepted => Ok(()),
        FailureCapture::RivalRunning => {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                if socket_accepts(path) {
                    return Ok(());
                }
                return Err(timed_out(path, what));
            }
            wait_for_socket(path, what, remaining)
        }
        FailureCapture::Exited(reason) => Err(failed(format!(
            "the {what} exited at once ({status}){}",
            stderr_suffix(&reason)
        ))),
    }
}

enum FailureCapture {
    SocketAccepted,
    RivalRunning,
    Exited(String),
}

/// What `program` writes to stderr when it fails within a few seconds.
///
/// Drains stderr concurrently (keeping the last 4000 bytes) so large failure
/// output never deadlocks a small OS pipe buffer, bounds the post-exit drain so
/// an inherited grandchild descriptor cannot hang, and returns early without
/// killing `child` if `path` starts accepting connections.
fn capture_failure_output(program: &Path, args: &[OsString], path: &Path) -> FailureCapture {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let Ok(mut child) = horon_agent_platform::spawn_detached_without_console_window(&mut command) else {
        return FailureCapture::Exited(String::new());
    };
    let stderr = std::sync::Arc::new(Mutex::new(String::new()));
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    if let Some(mut pipe) = child.stderr.take() {
        let stderr = std::sync::Arc::clone(&stderr);
        std::thread::spawn(move || {
            let _done = done_tx;
            let mut chunk = [0_u8; 1024];
            while let Ok(count) = pipe.read(&mut chunk) {
                if count == 0 {
                    break;
                }
                let mut captured = stderr.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                captured.push_str(&String::from_utf8_lossy(&chunk[..count]));
                if captured.len() > 4000 {
                    let mut keep_from = captured.len() - 4000;
                    while !captured.is_char_boundary(keep_from) {
                        keep_from += 1;
                    }
                    captured.drain(..keep_from);
                }
            }
        });
    } else {
        drop(done_tx);
    }

    let outcome = wait_until(Duration::from_secs(3), || {
        if socket_accepts(path) {
            return Some(None);
        }
        match child.try_wait() {
            Ok(Some(status)) => Some(Some(status)),
            _ => None,
        }
    });
    let status = match outcome {
        Some(None) => return FailureCapture::SocketAccepted,
        Some(Some(status)) => status,
        None => {
            if socket_accepts(path) {
                return FailureCapture::SocketAccepted;
            }
            horon_agent_platform::process::terminate_child(&mut child);
            match done_rx.recv_timeout(Duration::from_millis(150)) {
                Ok(()) | Err(_) => {}
            }
            let captured = stderr.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
            return FailureCapture::Exited(captured);
        }
    };
    match done_rx.recv_timeout(Duration::from_millis(200)) {
        Ok(()) | Err(_) => {}
    }
    if socket_accepts(path) {
        return FailureCapture::SocketAccepted;
    }
    let captured = stderr.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
    if status.success() || is_existing_instance_stderr(&captured) {
        return FailureCapture::RivalRunning;
    }
    FailureCapture::Exited(captured)
}

fn is_existing_instance_stderr(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("another horon-agent server process is already running")
        || lower.contains("refusing to replace active server socket")
        || lower.contains("another bridge already owns")
}

/// Arguments that start the harness API bridge on exactly `api`.
///
/// The socket is named rather than left to the child's own resolution. Both
/// sides agree today only because they share an environment; a caller-supplied
/// [`LaunchOptions::api_socket`] never reached the child, so the caller waited
/// on a path nothing would bind and reported a timeout while a healthy bridge
/// listened elsewhere. The waiter and the binder must be the same path on every
/// platform, where the endpoint is a Unix socket or a Windows named pipe.
fn bridge_launch(api: &Path, horon_agent: &Path, standalone: Option<&Path>) -> (PathBuf, Vec<OsString>) {
    match standalone {
        // The standalone binary takes the API socket positionally.
        Some(bridge) => (bridge.to_path_buf(), vec![api.as_os_str().to_owned()]),
        // Current HoronAgent distributions host the bridge as a CLI subcommand
        // so a desktop bundle only needs to ship one companion executable. The
        // standalone lookup stays for compatibility with older installations.
        None => (
            horon_agent.to_path_buf(),
            vec![
                OsString::from("api-bridge"),
                OsString::from("--api-socket"),
                api.as_os_str().to_owned(),
            ],
        ),
    }
}

fn spawn_detached(program: &Path, args: &[OsString]) -> std::io::Result<Child> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // The daemon and the bridge serve every client, not only the one starting
    // them, so neither may stop with this process's terminal. On Unix the child
    // leads a session of its own: closing the terminal that started it hangs up
    // only that terminal's session, and the bridge still ends by itself once no
    // client is connected and its parent is gone. On Windows a new process
    // group keeps the host's Ctrl+C or exit from reaching it, and
    // `CREATE_NO_WINDOW` gives a GUI host's child (HoronAgent Desktop) a hidden
    // console instead of a window. The caller does not wait for its end.
    horon_agent_platform::spawn_detached_without_console_window(&mut command)
}

/// Block until `path` accepts connections, or the timeout expires.
pub fn wait_for_socket(path: &Path, what: &str, timeout: Duration) -> Result<()> {
    wait_until(timeout, || socket_accepts(path).then_some(())).ok_or_else(|| timed_out(path, what))
}

fn timed_out(path: &Path, what: &str) -> Error {
    Error::new(
        ErrorKind::LaunchFailed,
        format!("timed out waiting for the {what} at {}", path.display()),
    )
}

/// Look for an answer until there is one, or the timeout expires.
fn wait_until<T>(timeout: Duration, mut look: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + timeout;
    // Runtime startup normally takes only a few milliseconds after the first
    // failed dial. A fixed 100ms sleep therefore imposed almost exactly 100ms
    // of artificial latency on every cold desktop launch. Look every millisecond
    // while a healthy start is due, then rarely, so a genuinely broken runtime
    // still costs little CPU while we wait for the diagnostic timeout.
    const STARTS_WITHIN: Duration = Duration::from_millis(200);
    let begun = Instant::now();
    while Instant::now() < deadline {
        if let Some(found) = look() {
            return Some(found);
        }
        let delay = if begun.elapsed() < STARTS_WITHIN { 1 } else { 25 };
        std::thread::sleep(Duration::from_millis(delay).min(deadline.saturating_duration_since(Instant::now())));
    }
    None
}

fn read_daemon_pid(home: &Path, runtime_dir: &Path) -> Option<i32> {
    let raw = fs::read(home.join("servers.json")).ok()?;
    let registry: Value = serde_json::from_slice(&raw).ok()?;
    let socket = runtime_dir.join("horon-agent.sock");
    registry.as_object()?.values().find_map(|entry| {
        let entry = entry.as_object()?;
        if Path::new(entry.get("socket")?.as_str()?) != socket {
            return None;
        }
        let pid = i32::try_from(entry.get("pid")?.as_i64()?).ok()?;
        (pid > 1).then_some(pid)
    })
}

pub(crate) fn stop_instance_daemon(home: &Path, runtime_dir: &Path) {
    if let Some(pid) = read_daemon_pid(home, runtime_dir) {
        stop_daemon_pid(pid);
    }
}

/// Pid of a daemon already registered for this runtime directory before the
/// launch started. A failed launch must not stop that daemon.
fn registered_daemon_pid(home: &Path, runtime_dir: &Path) -> Option<i32> {
    read_daemon_pid(home, runtime_dir)
}

/// Stop the daemon a failed launch registered. A daemon that was already
/// registered before the launch belongs to someone else and is left alone.
fn stop_daemon_started_by_failed_launch(home: &Path, runtime_dir: &Path, registered_before: Option<i32>) {
    if let Some(pid) = read_daemon_pid(home, runtime_dir)
        && Some(pid) != registered_before
    {
        stop_daemon_pid(pid);
    }
}

fn stop_daemon_pid(pid: i32) {
    let pid = pid as u32;
    // Ask politely, then force: the adapter sends the termination signal, waits
    // out the grace period, and escalates to a kill the daemon cannot ignore.
    if horon_agent_platform::terminate_process_group(pid, Duration::from_secs(2)) {
        return;
    }
    // The group signal reaches nothing when the recorded daemon is not a group
    // leader - one a supervisor started, or an older build's process. Stop that
    // process itself, which is what this caller did before the adapter owned
    // process control; the shared group call stays honest about the group it
    // could not reach.
    horon_agent_platform::terminate_process(pid, Duration::from_secs(5));
}

const INSTANCE_PREFIX: &str = "horon-agent-sdk-instance-";

/// Longest socket path that every system takes; macOS allows 103 bytes.
const MAX_SOCKET_PATH_BYTES: usize = 103;

/// Where a private instance lives: the temporary folder, or a shorter one when the
/// instance's sockets would not fit there. macOS gives every user a long one.
fn instance_root(temp: PathBuf) -> PathBuf {
    let longest = temp.join(format!("{INSTANCE_PREFIX}XXXXXX/run/horon-agent-debug.sock"));
    if longest.as_os_str().len() <= MAX_SOCKET_PATH_BYTES {
        return temp;
    }
    let mut shorter = ["/tmp", "/var/tmp"].into_iter().map(PathBuf::from);
    shorter.find(|root| root.is_dir()).unwrap_or(temp)
}

fn remove_ephemeral_home(home: &Path, timeout: Duration) {
    let Some(name) = home.file_name().and_then(OsStr::to_str) else {
        return;
    };
    if home.parent() != Some(instance_root(std::env::temp_dir()).as_path()) || !name.starts_with(INSTANCE_PREFIX) {
        return;
    }
    let deadline = Instant::now() + timeout;
    loop {
        let _ = fs::remove_dir_all(home);
        if !home.exists() || Instant::now() >= deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn stderr_suffix(stderr: &str) -> String {
    let clean = sanitize_stderr(stderr);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        format!(":\n{trimmed}")
    }
}

/// Remove 7-bit/8-bit ANSI escape sequences and non-newline/tab control
/// characters from captured child stderr so untrusted text (such as a quoted
/// `config.toml` line) cannot inject terminal control sequences.
fn sanitize_stderr(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == 0x1b {
            i += 1;
            if i >= bytes.len() {
                break;
            }
            match bytes[i] {
                b'[' => {
                    i += 1;
                    while i < bytes.len() && (0x20..=0x3f).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < bytes.len() && (0x40..=0x7e).contains(&bytes[i]) {
                        i += 1;
                    }
                }
                b']' => {
                    i += 1;
                    consume_escape_string(bytes, &mut i, true);
                }
                b'P' | b'X' | b'^' | b'_' => {
                    i += 1;
                    consume_escape_string(bytes, &mut i, false);
                }
                next if (0x20..=0x7e).contains(&next) => {
                    i += 1;
                }
                _ => {}
            }
            continue;
        }
        if b == 0xc2 && i + 1 < bytes.len() && (0x80..=0x9f).contains(&bytes[i + 1]) {
            let c1 = bytes[i + 1];
            i += 2;
            match c1 {
                0x9b => {
                    while i < bytes.len() && (0x20..=0x3f).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < bytes.len() && (0x40..=0x7e).contains(&bytes[i]) {
                        i += 1;
                    }
                }
                0x9d => consume_escape_string(bytes, &mut i, true),
                0x90 | 0x98 | 0x9e | 0x9f => consume_escape_string(bytes, &mut i, false),
                _ => {}
            }
            continue;
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        i += ch.len_utf8();
        if ch == '\r' {
            continue;
        }
        if ch == '\n' || ch == '\t' || !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

fn consume_escape_string(bytes: &[u8], i: &mut usize, allow_bel: bool) {
    while *i < bytes.len() {
        if allow_bel && bytes[*i] == 0x07 {
            *i += 1;
            break;
        }
        if bytes[*i] == 0x1b && *i + 1 < bytes.len() && bytes[*i + 1] == b'\\' {
            *i += 2;
            break;
        }
        if bytes[*i] == 0xc2 && *i + 1 < bytes.len() && bytes[*i + 1] == 0x9c {
            *i += 2;
            break;
        }
        *i += 1;
    }
}

fn home_dir() -> PathBuf {
    // Both variables are plain environment entries, so reading them needs no
    // operating-system branch; Windows sets only the second one.
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Resolve the user's platform horon-agent config directory.
///
/// The per-platform layout (macOS application support, Windows roaming data,
/// the XDG convention elsewhere) belongs to the platform adapter; a process with
/// no home directory falls back to a relative path, as it always has.
pub fn user_app_config_dir() -> PathBuf {
    horon_agent_platform::paths::user_config_dir("horon-agent")
        .unwrap_or_else(|| PathBuf::from(".").join("horon-agent"))
}

fn set_owner_only_dir(path: &Path) -> Result<()> {
    horon_agent_platform::fs::set_dir_permissions_owner_only(path).map_err(launch_io)
}

fn set_owner_only_file(path: &Path) -> Result<()> {
    horon_agent_platform::fs::set_file_permissions_owner_only(path).map_err(launch_io)
}

fn launch_io(error: std::io::Error) -> Error {
    Error::new(ErrorKind::LaunchFailed, error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `false` stands in for a program that refuses to start. The same file is
    /// read again for the reason, so the script says it on stderr.
    #[test]
    fn a_program_that_fails_at_once_ends_the_wait_with_its_reason() {
        if !Path::new("/bin/sh").is_file() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let args = [
            "-c",
            "printf '\\033[31mconfig.toml: line 3\\033[0m\\033]52;c;YWJj\\007\\n' >&2; exit 1",
        ]
        .map(OsString::from);
        let begun = Instant::now();
        let timeout = Duration::from_secs(30);
        let error = start(
            Path::new("/bin/sh"),
            &args,
            &dir.path().join("a.sock"),
            "bridge",
            timeout,
        )
        .unwrap_err();
        assert!(begun.elapsed() < timeout / 2);
        let text = error.to_string();
        assert!(
            text.contains("the bridge exited at once") && text.contains("config.toml: line 3"),
            "{text}"
        );
        assert!(
            !text.contains('\x1b') && !text.contains("[31m") && !text.contains("52;c;"),
            "ANSI/OSC escapes must be stripped from stderr: {text:?}"
        );
    }

    #[test]
    fn large_stderr_drains_tail_without_deadlock_and_ignores_inherited_grandchild_fd() {
        if !Path::new("/bin/sh").is_file() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        // Emit >70 KiB (exceeding OS pipe buffers) ahead of the final error,
        // and leave a background grandchild holding stderr open.
        let script =
            "(sleep 30) & head -c 70000 /dev/zero | tr '\\0' 'x' >&2; printf '\\nfatal config line 9\\n' >&2; exit 1";
        let args = ["-c", script].map(OsString::from);
        let begun = Instant::now();
        let error = start(
            Path::new("/bin/sh"),
            &args,
            &dir.path().join("b.sock"),
            "bridge",
            Duration::from_secs(10),
        )
        .unwrap_err();
        assert!(
            begun.elapsed() < Duration::from_secs(5),
            "must neither deadlock on pipe buffer nor wait for grandchild sleep: {:?}",
            begun.elapsed()
        );
        let text = error.to_string();
        assert!(text.contains("fatal config line 9"), "tail error missing: {text}");
    }

    #[test]
    fn slow_rival_and_transient_recovery_succeed_without_killing_listening_socket() {
        if !Path::new("/bin/sh").is_file()
            || !Command::new("python3")
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        {
            return;
        }

        // 1. Slow rival: child exits 1 reporting another server owns the lock
        // while the winner binds the socket after the 500ms RIVAL window.
        let root = instance_root(std::env::temp_dir());
        let dir = tempfile::tempdir_in(&root).unwrap();
        let sock = dir.path().join("r.sock");
        let sock_bg = sock.clone();
        let binder = std::thread::spawn(move || {
            let status = Command::new("python3")
                .args([
                    "-c",
                    "import socket, sys, time; time.sleep(0.75); s = socket.socket(socket.AF_UNIX); s.bind(sys.argv[1]); s.listen(16); time.sleep(1.0); s.close()",
                ])
                .arg(&sock_bg)
                .status()
                .expect("run python3 unix socket binder");
            assert!(status.success());
        });
        let args = [
            "-c",
            "echo 'Another horon-agent server process is already running on socket' >&2; exit 1",
        ]
        .map(OsString::from);
        start(Path::new("/bin/sh"), &args, &sock, "runtime", Duration::from_secs(5))
            .expect("rival start beyond 500ms must succeed once socket accepts");
        binder.join().unwrap();

        // 2. Transient first failure: run #1 exits 1; run #2 itself binds the
        // socket and stays alive. `start` must return Ok without killing run #2.
        let dir2 = tempfile::tempdir_in(&root).unwrap();
        let sock2 = dir2.path().join("t.sock");
        let marker = dir2.path().join("m");
        let script = format!(
            "if [ ! -f '{m}' ]; then : > '{m}'; exit 1; fi; exec python3 -c \"import socket, sys, time; s = socket.socket(socket.AF_UNIX); s.bind(sys.argv[1]); s.listen(16); time.sleep(1.5); s.close()\" '{s}'",
            m = marker.display(),
            s = sock2.display(),
        );
        let args2 = ["-c", &script].map(OsString::from);
        start(Path::new("/bin/sh"), &args2, &sock2, "bridge", Duration::from_secs(5))
            .expect("socket accepting during capture_failure_output must succeed");
        assert!(
            socket_accepts(&sock2),
            "run #2 listening socket must remain alive after start returns Ok"
        );
    }

    #[test]
    fn an_instance_leaves_a_temporary_folder_its_sockets_do_not_fit_in() {
        let short = PathBuf::from("/tmp");
        assert_eq!(instance_root(short.clone()), short);
        // As long as the one macOS gives a user.
        let long = PathBuf::from("/var/folders/6z/00znjmd54_v5r_ccgckhkz6r0000gn/T");
        let root = instance_root(long.clone());
        assert_eq!(
            root == long,
            !Path::new("/tmp").is_dir() && !Path::new("/var/tmp").is_dir()
        );
    }
}
