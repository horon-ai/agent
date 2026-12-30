//! Shared Tern environment detection, `settings.json` inspection, atomic
//! `agents.custom` registration, and `tern acp horon` handoff runner.
//!
//! Compiled into both `horon-agent` (`src/cli/tern_handoff.rs`) and `horon-tui`
//! (`packages/tern-plugin/mod.rs`) without introducing cross-crate dependencies
//! or OS `#[cfg]` gates.

use serde_json::{Map, Value, json};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata};
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[path = "launch_args.rs"]
pub(crate) mod launch_args;

const MAX_SETTINGS_BYTES: u64 = 1024 * 1024;
const RELOAD_TIMEOUT: Duration = Duration::from_millis(350);
const IMMEDIATE_FAILURE_WINDOW: Duration = Duration::from_secs(2);
const MACOS_APP_TERN: &str = "/Applications/Tern.app/Contents/MacOS/tern";

/// Outcome of ensuring Horon is registered in Tern's `settings.json`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Registration {
    /// Appended a new `id: "horon"` entry with this command string.
    Added(String),
    /// Repaired an existing dangling Horon entry with this command string.
    Updated(String),
    /// Kept an existing valid Horon entry (or unparseable/concurrently-changed file).
    Preserved(String),
    /// An unrelated user custom agent already owns `id: "horon"`. Never overwrite.
    Conflict,
    /// Tern config directory/file was absent and creation was not requested, or unsafe path.
    Skipped,
}

impl Registration {
    pub(crate) fn command(&self) -> Option<&str> {
        match self {
            Self::Added(cmd) | Self::Updated(cmd) | Self::Preserved(cmd) => Some(cmd.as_str()),
            Self::Conflict | Self::Skipped => None,
        }
    }

    pub(crate) fn wrote_file(&self) -> bool {
        matches!(self, Self::Added(_) | Self::Updated(_))
    }
}

/// Tern's app folder name inside the OS user configuration directory.
pub(crate) fn tern_config_app_name() -> &'static str {
    if matches!(env::consts::OS, "macos" | "windows") {
        "Tern"
    } else {
        "tern"
    }
}

/// Resolve `$TERN_CONFIG_DIR` when set, non-empty, and absolute; otherwise fall
/// back to `os_default`.
pub(crate) fn resolve_config_dir(tern_config_dir_env: Option<&OsStr>, os_default: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(raw) = tern_config_dir_env
        && !raw.is_empty()
    {
        let path = PathBuf::from(raw);
        if path.is_absolute() {
            return Some(path);
        }
    }
    os_default
}

/// Find an executable by name on `PATH` (honoring `PATHEXT` on Windows).
pub(crate) fn find_on_path(name: &str, path_env: Option<&OsStr>) -> Option<PathBuf> {
    let path_env = path_env?;
    let windows = env::consts::OS == "windows";
    let extensions: Vec<String> = if windows && Path::new(name).extension().is_none() {
        env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned())
            .split(';')
            .filter(|ext| !ext.is_empty())
            .map(str::to_owned)
            .collect()
    } else {
        vec![String::new()]
    };
    env::split_paths(path_env)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| extensions.iter().map(move |ext| dir.join(format!("{name}{ext}"))))
        .find(|candidate| candidate.is_file())
}

/// Resolve the Tern CLI executable:
/// `TERN_EXE` -> `TERN_ACP` -> `"tern"` on `PATH` -> macOS app bundle.
pub(crate) fn resolve_tern_binary(
    tern_exe_env: Option<&OsStr>,
    tern_acp_env: Option<&OsStr>,
    path_env: Option<&OsStr>,
) -> Option<PathBuf> {
    for candidate in [tern_exe_env, tern_acp_env].into_iter().flatten() {
        if let Some(found) = resolve_command_spec(candidate, path_env) {
            return Some(found);
        }
    }
    if let Some(found) = find_on_path("tern", path_env) {
        return Some(found);
    }
    if env::consts::OS == "macos" {
        let app = PathBuf::from(MACOS_APP_TERN);
        if app.is_file() {
            return Some(app);
        }
    }
    None
}

pub(crate) fn resolve_tern_binary_from_env() -> Option<PathBuf> {
    let tern_exe = env::var_os("TERN_EXE");
    let tern_acp = env::var_os("TERN_ACP");
    let path_env = env::var_os("PATH");
    resolve_tern_binary(tern_exe.as_deref(), tern_acp.as_deref(), path_env.as_deref())
}

fn resolve_command_spec(spec: &OsStr, path_env: Option<&OsStr>) -> Option<PathBuf> {
    if spec.is_empty() {
        return None;
    }
    let path = Path::new(spec);
    if has_path_separator(path) {
        return path.is_file().then(|| path.to_path_buf());
    }
    let name = spec.to_str()?;
    find_on_path(name, path_env)
}

fn has_path_separator(path: &Path) -> bool {
    let text = path.to_string_lossy();
    text.contains('/') || text.contains('\\')
}

pub(crate) fn is_bare_command(command: &str) -> bool {
    !command.is_empty() && !has_path_separator(Path::new(command))
}

fn strip_utf8_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)
}

/// Lowercased executable stem (basename without `.exe`/`.cmd`/`.bat`).
pub(crate) fn executable_stem(command: &str) -> String {
    let base = command.rsplit(['/', '\\']).next().unwrap_or(command);
    let lower = base.to_ascii_lowercase();
    for suffix in [".exe", ".cmd", ".bat"] {
        if let Some(stripped) = lower.strip_suffix(suffix) {
            return stripped.to_owned();
        }
    }
    lower
}

/// Whether `entry` in `agents.custom` belongs to Horon (either direct `horon acp`
/// / `horon-agent acp`, or the legacy `packages/tern-plugin` `sh .../acp.sh`).
pub(crate) fn is_horon_custom_agent(entry: &Value) -> bool {
    let Some(command) = entry.get("command").and_then(Value::as_str) else {
        return false;
    };
    let Some(args) = entry.get("args").and_then(Value::as_array) else {
        return false;
    };
    let Some(first_arg) = args.first().and_then(Value::as_str) else {
        return false;
    };
    let stem = executable_stem(command);
    if matches!(stem.as_str(), "horon" | "horon-agent" | "hrn") && first_arg == "acp" {
        return true;
    }
    if stem == "sh" && is_horon_plugin_acp_script(first_arg) {
        return true;
    }
    false
}

fn is_horon_plugin_acp_script(arg: &str) -> bool {
    let normalized = arg.replace('\\', "/");
    normalized.ends_with("/plugins/horon/acp.sh") || normalized.ends_with("/tern-plugin/acp.sh")
}

/// Whether an existing Horon `agents.custom` entry still points at an existing target.
fn horon_entry_target_exists(entry: &Value, path_env: Option<&OsStr>) -> bool {
    let Some(command) = entry.get("command").and_then(Value::as_str) else {
        return false;
    };
    let stem = executable_stem(command);
    if stem == "sh" {
        let Some(script) = entry
            .get("args")
            .and_then(Value::as_array)
            .and_then(|args| args.first())
            .and_then(Value::as_str)
        else {
            return false;
        };
        return Path::new(script).is_file();
    }
    let path = Path::new(command);
    if has_path_separator(path) {
        return path.is_file();
    }
    find_on_path(command, path_env).is_some()
}

fn read_bounded(file: &mut File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(MAX_SETTINGS_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SETTINGS_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Tern settings.json is too large",
        ));
    }
    Ok(bytes)
}

/// True when `settings.json` explicitly opts out of Tern native surfaces or
/// keeps Horon in TUI mode (`native_surfaces: false` or `"horon"` in `agents.keep_tui`).
pub(crate) fn is_opted_out_in_settings(dir: &Path) -> bool {
    let config_path = dir.join("settings.json");
    if !matches!(
        fs::symlink_metadata(&config_path),
        Ok(stat) if stat.is_file() && stat.len() <= MAX_SETTINGS_BYTES
    ) {
        return false;
    }
    let mut file = match File::open(&config_path) {
        Ok(file) => file,
        Err(_) => return false,
    };
    let bytes = match read_bounded(&mut file) {
        Ok(bytes) => bytes,
        Err(_) => return false,
    };
    let parsed = match serde_json::from_slice::<Value>(strip_utf8_bom(&bytes)) {
        Ok(value) => value,
        Err(_) => return false,
    };
    is_opted_out_value(&parsed)
}

pub(crate) fn is_opted_out_value(config: &Value) -> bool {
    if config.get("native_surfaces").and_then(Value::as_bool) == Some(false) {
        return true;
    }
    if let Some(agents) = config.get("agents").and_then(Value::as_object) {
        if agents.get("auto_acp").and_then(Value::as_bool) == Some(false) {
            return true;
        }
        if let Some(keep_tui) = agents.get("keep_tui").and_then(Value::as_array)
            && keep_tui.iter().any(|entry| entry.as_str() == Some("horon"))
        {
            return true;
        }
    }
    false
}

/// Choose the command string to register in Tern's `settings.json`.
///
/// Prefers `"horon"` whenever `horon` resolves on `PATH` on non-Windows so
/// already-installed versions of `packages/tern-plugin/window.luau` recognize
/// the entry without warning. Falls back to `absolute_fallback` when `horon` is
/// absent from `PATH`, on Windows, or when invoked directly from a standalone
/// custom build binary (`horon-agent` outside managed/npm layouts that differs
/// from `PATH`'s `horon`).
pub(crate) fn select_registered_command(
    absolute_fallback: Option<&Path>,
    invoked_exe: Option<&Path>,
    path_env: Option<&OsStr>,
) -> Option<String> {
    let fallback_str = absolute_fallback
        .filter(|path| path.is_absolute() && path.is_file())
        .and_then(|path| path.to_str())
        .map(str::to_owned);

    if env::consts::OS != "windows"
        && let Some(path_horon) = find_on_path("horon", path_env)
    {
        if should_prefer_custom_build_path(&path_horon, absolute_fallback, invoked_exe)
            && let Some(abs) = fallback_str
        {
            return Some(abs);
        }
        return Some("horon".to_owned());
    }

    fallback_str
}

/// True when the caller was explicitly launched from a standalone build dir
/// (e.g. `target/debug/horon-agent` or `target/debug/horon-tui`) whose agent
/// binary is NOT the `horon` on `PATH` and NOT inside an npm or managed build
/// layout. In that case, registering the absolute path on a fresh `settings.json`
/// avoids spawning a stale `horon` earlier on `PATH`.
fn should_prefer_custom_build_path(
    path_horon: &Path,
    absolute_fallback: Option<&Path>,
    invoked_exe: Option<&Path>,
) -> bool {
    let Some(fallback) = absolute_fallback.filter(|path| path.is_absolute() && path.is_file()) else {
        return false;
    };
    if let Some(invoked) = invoked_exe
        && let Some(name) = invoked.file_name().and_then(OsStr::to_str)
        && matches!(executable_stem(name).as_str(), "horon" | "hrn")
    {
        // Invoked as `horon` / `hrn`: caller prepends the invoked dir to PATH
        // (or invokes through a PATH wrapper shim), so bare `"horon"` resolves
        // to this binary without leaking internal launcher paths.
        return false;
    }
    if path_is_managed_or_npm(fallback) {
        return false;
    }
    let same_target = match (fs::canonicalize(path_horon), fs::canonicalize(fallback)) {
        (Ok(a), Ok(b)) => a == b,
        _ => path_horon == fallback,
    };
    !same_target
}

fn path_is_managed_or_npm(path: &Path) -> bool {
    if let Some(horon_home) = env::var_os("HORON_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        && (path.starts_with(horon_home.join("bin")) || path.starts_with(horon_home.join("builds")))
    {
        return true;
    }
    let mut prev_scope = false;
    let mut prev_horon = false;
    let mut prev_local = false;
    for component in path.components() {
        let name = component.as_os_str().to_string_lossy();
        if prev_scope && name.starts_with("horon-") {
            return true;
        }
        if prev_horon && (name == "builds" || name == "bin") {
            return true;
        }
        if prev_local && name == "bin" {
            return true;
        }
        prev_scope = name == "@horon-ai";
        prev_horon = name == ".horon";
        prev_local = name == ".local";
    }
    false
}

enum EditPlan {
    Write { bytes: Vec<u8>, outcome: Registration },
    NoWrite(Registration),
}

fn plan_horon_registration(bytes: &[u8], command: &str, path_env: Option<&OsStr>) -> Option<EditPlan> {
    let mut config = match serde_json::from_slice::<Value>(strip_utf8_bom(bytes)) {
        Ok(value) => value,
        Err(_) => return None,
    };
    let root = config.as_object_mut()?;
    let agents = root.entry("agents").or_insert_with(|| json!({}));
    let agents_obj = agents.as_object_mut()?;
    let custom = agents_obj.entry("custom").or_insert_with(|| json!([]));
    let custom_arr = custom.as_array_mut()?;

    if let Some(existing) = custom_arr
        .iter_mut()
        .find(|entry| entry.get("id").and_then(Value::as_str) == Some("horon"))
    {
        if !is_horon_custom_agent(existing) {
            return Some(EditPlan::NoWrite(Registration::Conflict));
        }
        if horon_entry_target_exists(existing, path_env) {
            let existing_cmd = existing
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or(command)
                .to_owned();
            return Some(EditPlan::NoWrite(Registration::Preserved(existing_cmd)));
        }
        let was_plugin_script = existing
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(|old| executable_stem(old) == "sh");
        let Some(entry_obj) = existing.as_object_mut() else {
            return Some(EditPlan::NoWrite(Registration::Conflict));
        };
        entry_obj.insert("command".to_owned(), Value::String(command.to_owned()));
        if was_plugin_script {
            entry_obj.insert("args".to_owned(), json!(["acp"]));
        }
        let updated = serialize_pretty(&config)?;
        return Some(EditPlan::Write {
            bytes: updated,
            outcome: Registration::Updated(command.to_owned()),
        });
    }

    let mut entry = Map::new();
    entry.insert("id".to_owned(), Value::String("horon".to_owned()));
    entry.insert("name".to_owned(), Value::String("Horon".to_owned()));
    entry.insert("command".to_owned(), Value::String(command.to_owned()));
    entry.insert("args".to_owned(), json!(["acp"]));
    custom_arr.push(Value::Object(entry));

    let updated = serialize_pretty(&config)?;
    Some(EditPlan::Write {
        bytes: updated,
        outcome: Registration::Added(command.to_owned()),
    })
}

fn serialize_pretty(value: &Value) -> Option<Vec<u8>> {
    let mut updated = match serde_json::to_vec_pretty(value) {
        Ok(bytes) => bytes,
        Err(_) => return None,
    };
    updated.push(b'\n');
    Some(updated)
}

fn publish_if_unchanged(
    dir: &Path,
    config: &Path,
    metadata: &Metadata,
    before: &[u8],
    updated: &[u8],
    outcome: Registration,
) -> io::Result<Registration> {
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.as_file().set_permissions(metadata.permissions())?;
    temp.write_all(updated)?;
    temp.as_file().sync_all()?;
    let stat = fs::symlink_metadata(config)?;
    if !stat.is_file()
        || stat.permissions() != metadata.permissions()
        || read_bounded(&mut File::open(config)?)? != before
    {
        return Ok(Registration::Skipped);
    }
    temp.persist(config).map_err(|error| error.error)?;
    Ok(outcome)
}

fn publish_new_file(dir: &Path, config: &Path, content: &[u8], outcome: Registration) -> io::Result<Registration> {
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(content)?;
    temp.as_file().sync_all()?;
    match temp.persist_noclobber(config) {
        Ok(_) => Ok(outcome),
        Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => Err(err.error),
        Err(err) => Err(err.error),
    }
}

/// Ensure Tern's `settings.json` has a valid `agents.custom` entry for `horon`.
///
/// - When `create_if_missing` is `true`, creates `dir` and `settings.json` if absent.
/// - When `create_if_missing` is `false`, creates `settings.json` only if `dir` already exists.
/// - Never follows symlinks for `dir` or `settings.json`, never overwrites an
///   unrelated `id: "horon"` entry, and preserves user `name`/`env` customizations.
pub(crate) fn register_horon(
    dir: &Path,
    command: &str,
    create_if_missing: bool,
    path_env: Option<&OsStr>,
) -> io::Result<Registration> {
    if !dir.is_absolute() || command.is_empty() {
        return Ok(Registration::Skipped);
    }
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Ok(Registration::Skipped),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if !create_if_missing {
                return Ok(Registration::Skipped);
            }
            fs::create_dir_all(dir)?;
            if !matches!(fs::symlink_metadata(dir), Ok(meta) if meta.is_dir()) {
                return Ok(Registration::Skipped);
            }
        }
        Err(error) => return Err(error),
    }

    let config = dir.join("settings.json");
    for attempt in 0..2 {
        match fs::symlink_metadata(&config) {
            Ok(stat) if stat.is_file() => {
                if stat.len() > MAX_SETTINGS_BYTES {
                    return Ok(Registration::Skipped);
                }
                let before = read_bounded(&mut File::open(&config)?)?;
                let plan = match plan_horon_registration(&before, command, path_env) {
                    Some(plan) => plan,
                    None => return Ok(Registration::Skipped),
                };
                return match plan {
                    EditPlan::NoWrite(outcome) => Ok(outcome),
                    EditPlan::Write { bytes, outcome } => {
                        publish_if_unchanged(dir, &config, &stat, &before, &bytes, outcome)
                    }
                };
            }
            Ok(_) => return Ok(Registration::Skipped),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let plan = match plan_horon_registration(b"{}", command, path_env) {
                    Some(EditPlan::Write { bytes, outcome }) => (bytes, outcome),
                    _ => return Ok(Registration::Skipped),
                };
                match publish_new_file(dir, &config, &plan.0, plan.1) {
                    Ok(outcome) => return Ok(outcome),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempt == 0 => continue,
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(Registration::Skipped)
}

/// Whether the process environment qualifies for automatic Tern GUI chat handoff.
pub(crate) fn should_handoff_env(
    stdin_is_tty: bool,
    stdout_is_tty: bool,
    get_env: impl Fn(&str) -> Option<OsString>,
    tmux_has_tsp: impl FnOnce() -> bool,
) -> bool {
    if !stdin_is_tty || !stdout_is_tty {
        return false;
    }
    if get_env("HORON_NO_TUI").is_some()
        || get_env("HORON_NO_TERN").is_some()
        || get_env("HORON_AGENT_DEBUG_CMD_PATH").is_some()
        || get_env("TERN_TSP").as_deref() == Some(OsStr::new("0"))
        || get_env("HORON_AGENT_PROTOCOL_MODE").as_deref() == Some(OsStr::new("acp"))
    {
        return false;
    }
    if ["STY", "ZELLIJ"]
        .iter()
        .any(|key| get_env(key).is_some_and(|value| !value.is_empty()))
    {
        return false;
    }
    if get_env("TMUX").is_some_and(|value| !value.is_empty()) {
        return tmux_has_tsp();
    }
    get_env("TERM_PROGRAM").as_deref() == Some(OsStr::new("tern"))
        || get_env("TERN_PANE").is_some_and(|value| !value.is_empty())
        || get_env("TERN_WINDOW_PANE").is_some_and(|value| !value.is_empty())
}

pub(crate) fn should_handoff_for_process() -> bool {
    should_handoff_env(
        io::stdin().is_terminal(),
        io::stdout().is_terminal(),
        |key| env::var_os(key),
        probe_tmux_tern_tsp,
    )
}

fn probe_tmux_tern_tsp() -> bool {
    match Command::new("tmux")
        .args(["show-options", "-qv", "@tern-tsp"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        Ok(probe) => probe.status.success() && !probe.stdout.iter().all(u8::is_ascii_whitespace),
        Err(_) => false,
    }
}

/// Ask a running Tern window to reload `settings.json` so a freshly added Horon
/// entry appears in Settings without restarting Tern. Strictly bounded.
pub(crate) fn reload_tern_config_best_effort(tern_exe: &Path) {
    let has_window_context = ["TERN_PANE", "TERN_WINDOW_PANE", "TERN_WINDOW_SOCKET"]
        .iter()
        .any(|key| env::var_os(key).is_some_and(|value| !value.is_empty()));
    if !has_window_context {
        return;
    }
    let mut child = match Command::new(tern_exe)
        .args(["ctl", "plugins", "run", "reload_config"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => return,
    };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if started.elapsed() < RELOAD_TIMEOUT => {
                std::thread::sleep(Duration::from_millis(15));
            }
            _ => {
                if child.kill().is_ok() {
                    drop(child.wait());
                }
                return;
            }
        }
    }
}

/// Build `PATH` with `dir` prepended (avoiding duplicate leading entry).
pub(crate) fn prepend_dir_to_path(dir: &Path, existing_path: Option<&OsStr>) -> Option<OsString> {
    let mut entries = vec![dir.to_path_buf()];
    if let Some(existing) = existing_path {
        entries.extend(env::split_paths(existing).filter(|entry| entry != dir));
    }
    let Ok(joined) = env::join_paths(entries) else {
        return None;
    };
    Some(joined)
}

fn build_tern_acp_command(
    tern_exe: &Path,
    extra_args: &[OsString],
    cwd: Option<&Path>,
    prepend_path_dir: Option<&Path>,
    env_vars: &[(String, OsString)],
) -> Command {
    let mut command = Command::new(tern_exe);
    command.args(["acp", "horon"]).args(extra_args);
    command.env_remove("HORON_TERN_CHAT");
    command.env_remove(launch_args::ACP_LAUNCH_ENV);
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    if let Some(dir) = prepend_path_dir
        && let Some(joined) = prepend_dir_to_path(dir, env::var_os("PATH").as_deref())
    {
        command.env("PATH", joined);
    }
    for (key, value) in env_vars {
        command.env(key, value);
    }
    command
}

/// Run `tern acp horon <extra_args>` in the current terminal with explicit
/// environment overrides.
///
/// Clears any stale inherited `HORON_TERN_CHAT` and
/// `HORON_AGENT_ACP_LAUNCH_JSON` before applying `env_vars`. Returns
/// `Some(exit_code)` once Tern takes over the chat session, or `None` when
/// Tern cannot start or rejects `acp` immediately before opening TSP (for
/// example Tern < 0.7.0), allowing a clean fallback to `horon-tui`.
pub(crate) fn run_tern_acp_with_env(
    tern_exe: &Path,
    extra_args: &[OsString],
    cwd: Option<&Path>,
    prepend_path_dir: Option<&Path>,
    env_vars: &[(String, OsString)],
) -> Option<i32> {
    let mut command = build_tern_acp_command(tern_exe, extra_args, cwd, prepend_path_dir, env_vars);
    let started = Instant::now();
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => return None,
    };
    let status = match child.wait() {
        Ok(status) => status,
        Err(_) => return None,
    };
    if status.success() {
        return Some(0);
    }
    let elapsed = started.elapsed();
    match status.code() {
        // Exit code 2: unknown subcommand/option (e.g. Tern < 0.7.0).
        Some(2) => None,
        // Exit code 1 within 2s: TSP handshake refused or agent failed before opening chat.
        Some(1) if elapsed < IMMEDIATE_FAILURE_WINDOW => None,
        Some(code) => Some(code),
        None => Some(1),
    }
}

/// Run `tern acp horon <extra_args>` in the current terminal.
///
/// Returns `Some(exit_code)` once Tern takes over the chat session, or `None`
/// when Tern cannot start or rejects `acp` immediately before opening TSP
/// (for example Tern < 0.7.0), allowing a clean fallback to `horon-tui`.
pub(crate) fn run_tern_acp(
    tern_exe: &Path,
    extra_args: &[OsString],
    cwd: Option<&Path>,
    prepend_path_dir: Option<&Path>,
) -> Option<i32> {
    run_tern_acp_with_env(tern_exe, extra_args, cwd, prepend_path_dir, &[])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_tern_acp_command_clears_stale_launch_env_and_applies_overrides() {
        let base = build_tern_acp_command(
            Path::new("/usr/local/bin/tern"),
            &[OsString::from("--model"), OsString::from("gpt-5")],
            Some(Path::new("/tmp/workspace")),
            None,
            &[],
        );
        let base_args: Vec<&OsStr> = base.get_args().collect();
        assert_eq!(
            base_args,
            vec![
                OsStr::new("acp"),
                OsStr::new("horon"),
                OsStr::new("--model"),
                OsStr::new("gpt-5"),
            ]
        );
        assert_eq!(base.get_current_dir(), Some(Path::new("/tmp/workspace")));
        let base_envs: Vec<(&OsStr, Option<&OsStr>)> = base.get_envs().collect();
        assert!(base_envs.contains(&(OsStr::new("HORON_TERN_CHAT"), None)));
        assert!(base_envs.contains(&(OsStr::new(launch_args::ACP_LAUNCH_ENV), None)));

        let overrides = vec![
            (launch_args::SOCKET_ENV.to_owned(), OsString::from("/tmp/h.sock")),
            (
                launch_args::ACP_LAUNCH_ENV.to_owned(),
                OsString::from(r#"{"model_preset":"astra-high"}"#),
            ),
        ];
        let with_env = build_tern_acp_command(Path::new("/usr/local/bin/tern"), &[], None, None, &overrides);
        let with_envs: Vec<(&OsStr, Option<&OsStr>)> = with_env.get_envs().collect();
        assert!(with_envs.contains(&(OsStr::new("HORON_TERN_CHAT"), None)));
        assert!(with_envs.contains(&(OsStr::new(launch_args::SOCKET_ENV), Some(OsStr::new("/tmp/h.sock")))));
        assert!(with_envs.contains(&(
            OsStr::new(launch_args::ACP_LAUNCH_ENV),
            Some(OsStr::new(r#"{"model_preset":"astra-high"}"#)),
        )));

        assert_eq!(
            run_tern_acp_with_env(Path::new("/nonexistent/horon-test-tern-binary"), &[], None, None, &[],),
            None
        );
    }
}
