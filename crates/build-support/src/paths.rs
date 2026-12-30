use super::{
    current_binary_path, read_current_version, read_shared_server_version, read_stable_version,
    shared_server_binary_path, stable_binary_path,
};
use anyhow::Result;
use horon_agent_storage as storage;
use horon_agent_time::Timestamp;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Get the horon-agent repository directory
pub fn get_repo_dir() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("HORON_AGENT_REPO_DIR") {
        let path = PathBuf::from(path);
        if is_horon_agent_repo(&path) {
            return Some(path);
        }
    }

    // First try: compile-time directory
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let path = PathBuf::from(manifest_dir);
    if let Some(repo) = find_repo_in_ancestors(&path) {
        return Some(repo);
    }

    // Fallback: check relative to executable
    if let Ok(exe) = std::env::current_exe() {
        // Assume structure: repo/target/<profile>/<binary> (platform-specific executable name)
        if let Some(repo) = exe.parent().and_then(|p| p.parent()).and_then(|p| p.parent())
            && is_horon_agent_repo(repo)
        {
            return Some(repo.to_path_buf());
        }
    }

    // Final fallback: search upward from current working directory.
    // This matters for self-dev sessions launched from the repo but running
    // from an installed canary/stable binary whose current_exe() is outside
    // the source tree.
    if let Ok(cwd) = std::env::current_dir()
        && let Some(repo) = find_repo_in_ancestors(&cwd)
    {
        return Some(repo);
    }

    None
}

pub fn find_repo_in_ancestors(start: &Path) -> Option<PathBuf> {
    for dir in start.ancestors() {
        if is_horon_agent_repo(dir) {
            return Some(dir.to_path_buf());
        }
    }
    None
}

pub fn binary_stem() -> &'static str {
    "horon-agent"
}

pub fn binary_name() -> &'static str {
    if cfg!(windows) {
        "horon-agent.exe"
    } else {
        binary_stem()
    }
}

/// Stem of the interactive client that ships beside `horon-agent` in a release.
pub fn tui_binary_stem() -> &'static str {
    "horon-tui"
}

/// File name of the interactive client (`horon-tui`, `horon-tui.exe` on Windows).
pub fn tui_binary_name() -> String {
    format!("{}{}", tui_binary_stem(), std::env::consts::EXE_SUFFIX)
}

/// Resolve a channel/launcher binary path to the file that actually runs.
///
/// Release archives install a tiny `horon-agent` wrapper script alongside the real
/// `horon-agent-<platform>.bin` payload (the wrapper sets `LD_LIBRARY_PATH` and execs
/// the payload). Channel symlinks point at the wrapper and reload/exec must
/// keep using the wrapper, but the *running process* (`current_exe()`) is the
/// payload. Any "is the candidate the same/newer binary than the running one?"
/// comparison must therefore compare payloads. Comparing the wrapper against
/// the payload compares two different files with unrelated mtimes, which made
/// `server_has_newer_binary()` report a phantom update forever and locked
/// post-`/update` sessions into an infinite reload loop.
///
/// Returns the canonicalized payload path when `path` resolves to a wrapper
/// script with a unique sibling `<stem>-*.bin` payload; otherwise returns the
/// canonicalized input path.
pub fn resolve_binary_payload(path: &Path) -> PathBuf {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    wrapper_payload_sibling(&canonical).unwrap_or(canonical)
}

fn wrapper_payload_sibling(path: &Path) -> Option<PathBuf> {
    let meta = std::fs::metadata(path).ok()?;
    // Wrapper scripts are a few hundred bytes; real binaries are tens of MB.
    // The size gate keeps us from reading a large binary just to check "#!".
    if !meta.is_file() || meta.len() > 4096 {
        return None;
    }
    let mut prefix = [0u8; 2];
    {
        use std::io::Read;
        let mut file = std::fs::File::open(path).ok()?;
        file.read_exact(&mut prefix).ok()?;
    }
    if &prefix != b"#!" {
        return None;
    }
    let dir = path.parent()?;
    let stem = path.file_stem()?.to_str()?;
    let payload_prefix = format!("{stem}-");
    let mut payload: Option<PathBuf> = None;
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name();
        let name = name.to_str()?;
        if name.starts_with(&payload_prefix) && name.ends_with(".bin") {
            if payload.is_some() {
                // Ambiguous: more than one payload candidate. Refuse to guess.
                return None;
            }
            payload = Some(entry.path());
        }
    }
    payload.filter(|p| p.is_file())
}

fn profile_binary_path(repo_dir: &Path, profile: &str) -> PathBuf {
    repo_dir.join("target").join(profile).join(binary_name())
}

pub fn release_binary_path(repo_dir: &Path) -> PathBuf {
    profile_binary_path(repo_dir, "release")
}

fn binary_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok().and_then(|meta| meta.modified().ok())
}

fn newest_existing_binary(candidates: Vec<(PathBuf, &'static str)>) -> Option<(PathBuf, &'static str)> {
    candidates
        .into_iter()
        .filter(|(path, _)| path.exists())
        .max_by_key(|(path, _)| binary_mtime(path))
}

fn existing_binary(path: Result<PathBuf>, label: &'static str) -> Option<(PathBuf, &'static str)> {
    path.ok().filter(|path| path.exists()).map(|path| (path, label))
}

pub fn current_binary_built_at() -> Option<Timestamp> {
    let modified: SystemTime = std::env::current_exe()
        .ok()
        .and_then(|path| std::fs::metadata(path).ok())
        .and_then(|meta| meta.modified().ok())?;
    Some(Timestamp::from(modified))
}

/// `YYYY-MM-DD HH:MM:SS +0000`, the same text the previous formatter produced
/// for a UTC build time. Built from calendar components so no formatting step
/// can fail and no fallback text is needed.
///
/// `embedded` is the time a release binary carries, in seconds since the epoch;
/// without one the file's own date stands for it.
pub fn current_binary_build_time_string(embedded: Option<&str>) -> Option<String> {
    let embedded = embedded
        .and_then(|seconds| match seconds.parse() {
            Ok(seconds) => SystemTime::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(seconds)),
            Err(_) => None,
        })
        .map(Timestamp::from);
    let at = embedded.or_else(current_binary_built_at)?.utc();
    let offset = at.offset().whole_seconds();
    let sign = if offset < 0 { '-' } else { '+' };
    let magnitude = offset.unsigned_abs();
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {sign}{:02}{:02}",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second(),
        magnitude / 3_600,
        magnitude % 3_600 / 60,
    ))
}

fn home_dir() -> Result<PathBuf> {
    std::env::var("HOME")
        .map(PathBuf::from)
        .or_else(|_| std::env::var("USERPROFILE").map(PathBuf::from))
        .map_err(|_| anyhow::anyhow!("HOME/USERPROFILE not set"))
}

fn non_empty_env_path(name: &str) -> Option<PathBuf> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Directory for the single launcher path users execute from PATH.
///
/// Defaults to `~/.local/bin` on Unix, `%LOCALAPPDATA%\horon-agent\bin` on Windows.
/// Overridable with `HORON_AGENT_INSTALL_DIR`.
pub fn launcher_dir() -> Result<PathBuf> {
    if let Some(custom) = non_empty_env_path("HORON_AGENT_INSTALL_DIR") {
        return Ok(custom);
    }

    if let Some(sandbox_home) = non_empty_env_path("HORON_HOME") {
        return Ok(sandbox_home.join("bin"));
    }

    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            return Ok(PathBuf::from(local).join("horon-agent").join("bin"));
        }
        Ok(home_dir()?
            .join("AppData")
            .join("Local")
            .join("horon-agent")
            .join("bin"))
    }
    #[cfg(not(windows))]
    {
        Ok(home_dir()?.join(".local").join("bin"))
    }
}

/// Path to the launcher binary (`~/.local/bin/horon-agent` by default).
pub fn launcher_binary_path() -> Result<PathBuf> {
    Ok(launcher_dir()?.join(binary_name()))
}

/// Extra launcher names installed next to `horon-agent`. They run the same binary.
pub const LAUNCHER_ALIASES: [&str; 2] = ["horon", "hrn"];

fn alias_file_name(alias: &str) -> String {
    format!("{alias}{}", std::env::consts::EXE_SUFFIX)
}

/// Paths of the alias launchers (`horon`, `hrn`) in the launcher directory.
pub fn launcher_alias_paths() -> Result<Vec<PathBuf>> {
    let dir = launcher_dir()?;
    Ok(LAUNCHER_ALIASES
        .iter()
        .map(|alias| dir.join(alias_file_name(alias)))
        .collect())
}

/// Path of the `horon-tui` launcher installed next to `horon-agent`.
pub fn launcher_tui_path() -> Result<PathBuf> {
    Ok(launcher_dir()?.join(tui_binary_name()))
}

/// A matching filename alone could belong to a different installation.
/// Check the link itself so a missing channel can still be repaired.
fn links_to_channel(link: &Path, name: &str) -> bool {
    let (Ok(target), Ok(builds)) = (std::fs::read_link(link), crate::builds_dir()) else {
        return false;
    };
    let target = link.parent().unwrap_or(Path::new(".")).join(target);
    ["current", "stable"]
        .iter()
        .any(|channel| target == builds.join(channel).join(name))
        || (name == binary_name() && launcher_binary_path().is_ok_and(|path| path == target))
}

/// An existing regular alias is ours only if it matches the previous launcher.
fn alias_is_replaceable(alias: &Path, previous_launcher: Option<&[u8]>) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(alias) else {
        return !alias.exists();
    };
    if meta.file_type().is_symlink() {
        return links_to_channel(alias, binary_name());
    }
    meta.is_file()
        && previous_launcher.is_some_and(|previous| {
            meta.len() == previous.len() as u64 && std::fs::read(alias).is_ok_and(|bytes| bytes == previous)
        })
}

/// The `horon-tui` launcher is ours to replace when it is absent, a symlink to this
/// installation’s `horon-tui` file (Unix), or a byte-identical copy of a client in an installed
/// version directory (Windows, where launchers are copies). A different program
/// that happens to use the name is left alone.
fn tui_launcher_is_replaceable(launcher: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(launcher) else {
        return !launcher.exists();
    };
    if meta.file_type().is_symlink() {
        return links_to_channel(launcher, &tui_binary_name());
    }
    if !meta.is_file() {
        return false;
    }
    let Ok(bytes) = std::fs::read(launcher) else {
        return false;
    };
    let Ok(builds) = crate::builds_dir() else {
        return false;
    };
    let Ok(entries) = std::fs::read_dir(builds.join("versions")) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let client = entry.path().join(tui_binary_name());
        std::fs::metadata(&client).is_ok_and(|client_meta| client_meta.len() == meta.len())
            && std::fs::read(&client).is_ok_and(|client_bytes| client_bytes == bytes)
    })
}

fn update_launcher_symlink(target: &Path) -> Result<PathBuf> {
    let launcher = launcher_binary_path()?;

    if let Some(parent) = launcher.parent() {
        storage::ensure_dir(parent)?;
    }

    // Where launchers are copies/hard-links (Windows), ownership of an existing
    // regular alias is judged against the launcher's content from before this
    // swap. Skip reading the full launcher binary when no regular alias exists.
    let aliases = launcher_alias_paths()?;
    let has_regular_alias = aliases.iter().any(|alias| {
        std::fs::symlink_metadata(alias).is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_file())
    });
    let previous_launcher = if has_regular_alias {
        match std::fs::symlink_metadata(&launcher) {
            Ok(meta) if meta.is_file() => std::fs::read(&launcher).map(Some)?,
            _ => None,
        }
    } else {
        None
    };

    let temp = launcher.parent().unwrap_or_else(|| Path::new(".")).join(format!(
        ".{}-launcher-{}",
        binary_stem(),
        std::process::id()
    ));

    crate::platform_support::atomic_symlink_swap(target, &launcher, &temp)?;

    // The alias directory is the launcher directory, which was just written.
    for alias in aliases {
        if alias_is_replaceable(&alias, previous_launcher.as_deref()) {
            crate::platform_support::atomic_symlink_swap(target, &alias, &temp)?;
        }
    }

    // The interactive client launcher follows the channel's client, so a shell
    // that runs `horon-tui` gets the same release as `horon`. A channel without a
    // client (a platform that ships none) leaves the launcher as it is.
    let channel_tui = target.with_file_name(tui_binary_name());
    if channel_tui.is_file() {
        let tui_launcher = launcher_tui_path()?;
        if tui_launcher_is_replaceable(&tui_launcher) {
            let tui_temp = launcher.parent().unwrap_or_else(|| Path::new(".")).join(format!(
                ".{}-launcher-{}",
                tui_binary_stem(),
                std::process::id()
            ));
            crate::platform_support::atomic_symlink_swap(&channel_tui, &tui_launcher, &tui_temp)?;
        }
    }
    Ok(launcher)
}

/// Update launcher path to point at the current channel binary.
pub fn update_launcher_symlink_to_current() -> Result<PathBuf> {
    let current = current_binary_path()?;
    update_launcher_symlink(&current)
}

/// Update launcher path to point at the stable channel binary.
pub fn update_launcher_symlink_to_stable() -> Result<PathBuf> {
    let stable = stable_binary_path()?;
    update_launcher_symlink(&stable)
}

/// Resolve which client binary should be considered for launches, updates, and reloads.
///
/// Order matters:
/// - Prefer the published `current` channel first (active local build)
/// - Then launcher path
/// - Then stable channel path
/// - Finally currently running executable
pub fn client_update_candidate() -> Option<(PathBuf, &'static str)> {
    if let Some(current) = existing_binary(current_binary_path(), "current") {
        return Some(current);
    }

    if let Some(launcher) = existing_binary(launcher_binary_path(), "launcher") {
        return Some(launcher);
    }

    if let Some(stable) = existing_binary(stable_binary_path(), "stable") {
        return Some(stable);
    }

    std::env::current_exe().ok().map(|exe| (exe, "current"))
}

/// Resolve the binary that the shared daemon should spawn or reload into.
///
/// This intentionally does not follow the fast-moving `current` channel. The
/// shared server should only run binaries that were explicitly promoted onto the
/// shared-server channel (or stable as fallback), so local dirty self-dev builds
/// stop taking out every client by accident.
pub fn shared_server_update_candidate() -> Option<(PathBuf, &'static str)> {
    if let Some(shared_server) = existing_binary(shared_server_binary_path(), "shared-server")
        && shared_server_channel_is_current_enough()
    {
        return Some(shared_server);
    }

    if let Some(stable) = existing_binary(stable_binary_path(), "stable") {
        return Some(stable);
    }

    std::env::current_exe().ok().map(|exe| (exe, "current"))
}

fn shared_server_channel_is_current_enough() -> bool {
    let shared = read_shared_server_version().ok().flatten();
    let Some(shared) = shared.as_deref().map(str::trim).filter(|value| !value.is_empty()) else {
        return false;
    };

    let stable = read_stable_version().ok().flatten();
    if stable
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .is_some_and(|stable| stable == shared)
    {
        return true;
    }

    let current = read_current_version().ok().flatten();
    current
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .is_some_and(|current| current == shared)
}

fn normalize_version_marker(value: &str) -> String {
    let value = value.trim();
    let value = value.strip_prefix('v').unwrap_or(value);
    value.split([' ', '(', ')']).next().unwrap_or(value).trim().to_string()
}

pub fn version_matches_installed_channel(version: &str, git_hash: &str) -> bool {
    let version = normalize_version_marker(version);
    let git_hash = git_hash.trim();
    let mut saw_marker = false;
    for marker in [read_stable_version(), read_current_version()] {
        let Some(marker) = marker.ok().flatten() else {
            continue;
        };
        let marker_trimmed = marker.trim();
        if marker_trimmed.is_empty() {
            continue;
        }
        saw_marker = true;
        if normalize_version_marker(marker_trimmed) == version {
            return true;
        }
        if !git_hash.is_empty()
            && git_hash != "unknown"
            && (marker_trimmed == git_hash || marker_trimmed.starts_with(git_hash))
        {
            return true;
        }
    }
    !saw_marker
}

/// Resolve the best binary to use for `/reload`.
///
/// This mostly follows `client_update_candidate`, but if a freshly built repo
/// release binary exists and is newer than the selected channel binary, prefer
/// that so local rebuilds can reload correctly even if publishing the build
/// failed.
pub fn preferred_reload_candidate() -> Option<(PathBuf, &'static str)> {
    let candidate = client_update_candidate();

    let repo_binary = get_repo_dir()
        .and_then(|repo_dir| newest_existing_binary(vec![(release_binary_path(&repo_dir), "repo-release")]));

    let repo_is_newer = |repo: &Path, current: &Path| {
        // `current` may be a channel symlink to a release wrapper script;
        // compare the payload that actually runs, not the wrapper.
        match (binary_mtime(repo), binary_mtime(&resolve_binary_payload(current))) {
            (Some(repo), Some(current)) => repo > current,
            (Some(_), None) => true,
            _ => false,
        }
    };

    match (repo_binary, candidate) {
        (Some((repo, label)), Some((current, _))) if repo_is_newer(&repo, &current) => Some((repo, label)),
        (Some((repo, label)), None) => Some((repo, label)),
        (_, Some(candidate)) => Some(candidate),
        (None, None) => None,
    }
}

/// Check if a directory is the horon-agent repository
pub fn is_horon_agent_repo(dir: &Path) -> bool {
    // Check for Cargo.toml with name = "horon-agent"
    let cargo_toml = dir.join("Cargo.toml");
    if !cargo_toml.exists() {
        return false;
    }

    // Check for a .git directory or gitdir file (worktrees use a file).
    if !dir.join(".git").exists() {
        return false;
    }

    // Read Cargo.toml and check package name
    if let Ok(content) = std::fs::read_to_string(&cargo_toml)
        && content.contains("name = \"horon-agent\"")
    {
        return true;
    }

    false
}
