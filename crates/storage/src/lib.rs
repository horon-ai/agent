use anyhow::Result;
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::io::Write;
use std::path::{Path, PathBuf};

mod active_pids;
pub use active_pids::{
    SessionCounts, SessionPresence, StreamingGuard, active_pids_dir, active_session_ids, find_active_session_id_by_pid,
    internal_pids_dir, mark_streaming, prune_active_pids_owned_by, prune_active_pids_owned_by_before,
    prune_dead_owner_markers, register_active_pid, session_counts, session_is_internal, session_presence,
    set_session_internal, streaming_pids_dir, streaming_session_ids, unmark_streaming, unregister_active_pid,
    user_session_counts, user_session_presence,
};

mod session_lease;
pub use session_lease::{
    SessionLease, SessionLeaseBlock, read_session_lease, remove_session_lease, session_lease_block, session_leases_dir,
    write_session_lease,
};

/// Serialize this crate's tests that mutate `HORON_HOME`.
#[cfg(test)]
pub(crate) fn test_horon_agent_home_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Platform-aware runtime directory for sockets and ephemeral state.
///
/// - Linux: `$XDG_RUNTIME_DIR` (typically `/run/user/<uid>`)
/// - macOS: `$TMPDIR` (per-user, e.g. `/var/folders/xx/.../T/`)
/// - Fallback: `std::env::temp_dir()`
///
/// Can be overridden with `$HORON_AGENT_RUNTIME_DIR`.
fn non_blank_env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|value| !value.to_string_lossy().trim().is_empty())
        .map(PathBuf::from)
}

pub fn runtime_dir() -> PathBuf {
    // Set but blank is unset: it would name the working directory or a folder called ` `.
    for key in ["HORON_AGENT_RUNTIME_DIR", "XDG_RUNTIME_DIR"] {
        if let Some(dir) = non_blank_env_path(key) {
            return dir;
        }
    }
    if let Some(dir) = horon_agent_platform::paths::user_runtime_dir() {
        return dir;
    }

    let dir = fallback_runtime_dir();
    ensure_private_runtime_dir(&dir);
    dir
}

fn fallback_runtime_dir() -> PathBuf {
    std::env::temp_dir().join(format!(
        "horon-agent-{}",
        horon_agent_platform::paths::user_discriminator()
    ))
}

fn ensure_private_runtime_dir(path: &Path) {
    let _ = horon_agent_platform::create_private_dir(path, true);
    horon_agent_platform::fs::harden_dir_permissions(path);
}

/// The folder `HORON_HOME` names. A blank value names none: as a path it would
/// be the current directory, or one called ` ` in it.
pub fn configured_home() -> Option<PathBuf> {
    non_blank_env_path("HORON_HOME")
}

pub fn horon_agent_dir() -> Result<PathBuf> {
    if let Some(home) = configured_home() {
        return Ok(home);
    }

    let home = horon_agent_platform::paths::home_dir().ok_or_else(|| anyhow::anyhow!("No home directory"))?;
    Ok(home.join(".horon"))
}

/// Whether `HORON_HOME` redirects this process away from the user's real
/// `~/.horon` directory.
///
/// Sandboxed runs must not consult machine-global resources, such as the macOS
/// Keychain, that cannot be redirected beneath `HORON_HOME`.
pub fn running_with_sandboxed_home() -> bool {
    let Some(configured) = configured_home() else {
        return false;
    };
    let Some(default) = horon_agent_platform::paths::home_dir().map(|home| home.join(".horon")) else {
        return true;
    };

    match (configured.canonicalize(), default.canonicalize()) {
        (Ok(configured), Ok(default)) => configured != default,
        _ => configured != default,
    }
}

/// How a message names `relative` in the home folder: `~/.horon/...`, or the
/// whole path when `HORON_HOME` is set.
pub fn home_file(relative: &str) -> String {
    match configured_home() {
        Some(home) => home.join(relative).display().to_string(),
        None => format!("~/.horon/{relative}"),
    }
}

pub fn logs_dir() -> Result<PathBuf> {
    Ok(horon_agent_dir()?.join("logs"))
}

/// Durable state directory for state that must survive reboots.
///
/// [`runtime_dir`] typically resolves to a tmpfs (for example
/// `/run/user/<uid>` on Linux) that is wiped on reboot, so it must only hold
/// sockets and truly ephemeral state. State that has to outlive a reboot,
/// such as swarm plans and member records, belongs here instead: it resolves
/// to `~/.horon/state` (respecting `HORON_HOME`).
///
/// When `HORON_AGENT_RUNTIME_DIR` is set (tests and sandboxed temp servers), it
/// takes precedence so isolated runs never touch the real horon-agent home.
pub fn durable_state_dir() -> PathBuf {
    if let Some(dir) = non_blank_env_path("HORON_AGENT_RUNTIME_DIR") {
        return dir.join("durable-state");
    }
    match horon_agent_dir() {
        Ok(dir) => dir.join("state"),
        Err(_) => runtime_dir().join("durable-state"),
    }
}

/// Resolve horon-agent's app-owned config directory.
///
/// Default location is the platform config dir + `horon-agent` (for example
/// `~/.config/horon-agent` on Linux). When `HORON_HOME` is set, sandbox this under
/// `$HORON_HOME/config/horon-agent` so self-dev/tests do not leak into the user's
/// real config directory.
pub fn app_config_dir() -> Result<PathBuf> {
    if let Some(home) = configured_home() {
        return Ok(home.join("config").join("horon-agent"));
    }

    horon_agent_platform::paths::user_config_dir("horon-agent")
        .ok_or_else(|| anyhow::anyhow!("No config directory found"))
}

/// Resolve a path under the user's home directory, but sandbox it under
/// `$HORON_HOME/external/` when `HORON_HOME` is set.
///
/// This keeps external provider auth files isolated during tests and sandboxed
/// runs without changing default on-disk locations for normal users.
pub fn user_home_path(relative: impl AsRef<Path>) -> Result<PathBuf> {
    let relative = relative.as_ref();
    if relative.is_absolute() {
        anyhow::bail!("user_home_path expects a relative path, got {}", relative.display());
    }

    if let Some(home) = configured_home() {
        return Ok(home.join("external").join(relative));
    }

    let home = horon_agent_platform::paths::home_dir().ok_or_else(|| anyhow::anyhow!("No home directory"))?;
    Ok(home.join(relative))
}

fn is_non_symlink_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
}

/// Best-effort startup hardening for local config dirs that may store credentials.
///
/// This intentionally ignores failures so startup does not fail on exotic
/// filesystems, but it narrows exposure on typical Unix systems. Symlinks are
/// skipped so a redirected path never changes permissions on its target.
pub fn harden_user_config_permissions() {
    // The platform decides how far this can go and how much it may cost: Unix
    // chmods now, while Windows defers the ACL replacement so startup does not
    // inherit its latency.
    if let Some(config_dir) = horon_agent_platform::paths::user_config_dir("horon-agent")
        && is_non_symlink_dir(&config_dir)
    {
        horon_agent_platform::fs::harden_credential_dir_permissions(&config_dir);
    }

    if let Ok(horon_agent_home) = horon_agent_dir()
        && is_non_symlink_dir(&horon_agent_home)
    {
        horon_agent_platform::fs::harden_credential_dir_permissions(&horon_agent_home);
    }
}

/// Best-effort hardening for a secret-bearing file and its parent directory.
///
/// This is used before reading credential files so legacy permissive modes can
/// be tightened opportunistically.
pub fn harden_secret_file_permissions(path: &Path) {
    if let Some(parent) = path.parent() {
        horon_agent_platform::fs::harden_credential_dir_permissions(parent);
    }
    if std::fs::symlink_metadata(path)
        .is_ok_and(|meta| !horon_agent_platform::fs::is_path_link(&meta) && meta.file_type().is_file())
    {
        horon_agent_platform::fs::harden_credential_file_permissions(path);
    }
}

/// Read a UTF-8 secret-bearing file without following symlinks or blocking on
/// non-regular files such as FIFOs.
pub fn read_secret_text(path: &Path) -> std::io::Result<String> {
    use std::io::Read as _;

    let meta = std::fs::symlink_metadata(path)?;
    if horon_agent_platform::fs::is_path_link(&meta) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "refusing secret file {}: symbolic links are not allowed",
                path.display()
            ),
        ));
    }
    if !meta.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("refusing secret file {}: not a regular file", path.display()),
        ));
    }
    let mut options = horon_agent_platform::fs::no_follow_open_options();
    horon_agent_platform::fs::harden_credential_open(&mut options, path)?;
    let mut file = options.read(true).open(path)?;
    let actual = file.metadata()?;
    if !actual.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("refusing secret file {}: not a regular file", path.display()),
        ));
    }
    let mut content = String::new();
    file.read_to_string(&mut content)?;
    Ok(content)
}

/// Validate an external auth file managed by another tool before reading it.
///
/// horon-agent intentionally avoids mutating these files. We also reject obvious risky
/// cases like symlinks so a remembered trust decision stays bound to a real file
/// path rather than an arbitrary redirect.
pub fn validate_external_auth_file(path: &Path) -> Result<PathBuf> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|e| anyhow::anyhow!("Failed to inspect external auth file {}: {}", path.display(), e))?;
    if metadata.file_type().is_symlink() {
        anyhow::bail!("Refusing to read external auth file via symlink: {}", path.display());
    }
    if !metadata.is_file() {
        anyhow::bail!("External auth path is not a regular file: {}", path.display());
    }
    std::fs::canonicalize(path)
        .map_err(|e| anyhow::anyhow!("Failed to canonicalize external auth file {}: {}", path.display(), e))
}

pub fn ensure_dir(path: &Path) -> Result<()> {
    if !path.exists() {
        horon_agent_platform::create_private_dir(path, true)?;
        horon_agent_platform::fs::set_dir_permissions_owner_only(path)?;
    }
    Ok(())
}

pub fn write_text_secret(path: &Path, content: &str) -> Result<()> {
    write_bytes_inner(path, content.as_bytes(), true, true)
}

pub fn upsert_env_file_value(path: &Path, env_key: &str, value: Option<&str>) -> Result<()> {
    let mut key_bytes = env_key.bytes();
    let key_is_safe = key_bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && key_bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    if !key_is_safe {
        anyhow::bail!("invalid environment variable name");
    }
    if value.is_some_and(|value| value.contains(['\r', '\n'])) {
        anyhow::bail!("environment variable value cannot contain a newline");
    }

    let existing = match read_secret_text(path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err.into()),
    };
    let prefix = format!("{}=", env_key);

    let mut lines = Vec::new();
    let mut replaced = false;
    for line in existing.lines() {
        if line.starts_with(&prefix) {
            replaced = true;
            if let Some(value) = value {
                lines.push(format!("{}={}", env_key, value));
            }
        } else {
            lines.push(line.to_string());
        }
    }

    if !replaced && let Some(value) = value {
        lines.push(format!("{}={}", env_key, value));
    }

    let mut content = lines.join("\n");
    if !content.is_empty() {
        content.push('\n');
    }
    write_text_secret(path, &content)
}

pub fn write_json<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    write_json_inner(path, value, true, false)
}

pub fn write_json_secret<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    write_json_inner(path, value, true, true)
}

/// [`write_json_fast`] for a file only its owner may read.
pub fn write_json_secret_fast<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    write_json_inner(path, value, false, true)
}

/// Fast JSON write: atomic rename but no fsync. Good for frequent saves where
/// durability on power loss is not critical (e.g., session saves during tool execution).
/// Data is still safe against process crashes (atomic rename protects against partial writes).
pub fn write_json_fast<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    write_json_inner(path, value, false, false)
}

/// Atomically write raw bytes to `path` (temp file + rename), fsync'd for
/// durability. Used for editing user config files where a torn write would be
/// catastrophic.
pub fn write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    write_bytes_inner(path, bytes, true, false)
}

fn write_json_inner<T: Serialize + ?Sized>(path: &Path, value: &T, durable: bool, secret: bool) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    write_bytes_inner(path, &bytes, durable, secret)
}

fn write_bytes_inner(path: &Path, bytes: &[u8], durable: bool, secret: bool) -> Result<()> {
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
        if secret {
            // Writes remain strict even though read-time legacy repair is
            // deferred on Windows. Harden the container before any secret
            // bytes are created so a permissive inherited ACL is never
            // published, even briefly.
            horon_agent_platform::fs::set_dir_permissions_owner_only(parent)?;
        }
    }

    let pid = std::process::id();
    let nonce: u64 = rand::random();
    let tmp_path = path.with_extension(format!("tmp.{}.{}", pid, nonce));

    let result = (|| -> Result<()> {
        let file = std::fs::File::create(&tmp_path)?;
        if secret {
            horon_agent_platform::fs::set_file_permissions_owner_only(&tmp_path)?;
        }
        let mut writer = std::io::BufWriter::new(file);
        writer.write_all(bytes)?;
        let file = writer
            .into_inner()
            .map_err(|e| anyhow::anyhow!("flush failed: {}", e))?;

        if durable {
            file.sync_all()?;
        }

        if path.exists() {
            let bak_path = path.with_extension("bak");
            if secret {
                horon_agent_platform::fs::set_file_permissions_owner_only(path)?;
            }
            // Preserve the previous version as .bak without ever leaving the
            // primary path missing where the platform allows it: the backup is a
            // hard link to the old inode, so concurrent readers always see
            // either the old or the new content, never ENOENT. (The old
            // rename-away approach opened a window where the primary did not
            // exist, which made concurrent load-all style readers silently drop
            // entries, e.g. self-dev build requests "disappearing" from the
            // queue.) Windows has no hard-linked replace, so the primary is
            // briefly absent there.
            let _ = horon_agent_platform::fs::rotate_backup(path, &bak_path);
            if secret && bak_path.exists() {
                horon_agent_platform::fs::set_file_permissions_owner_only(&bak_path)?;
            }
        }

        std::fs::rename(&tmp_path, path)?;
        if secret {
            horon_agent_platform::fs::set_file_permissions_owner_only(path)?;
        }

        // A durable write also has to reach the directory entry that names it;
        // Windows journals that entry itself and does nothing here.
        if durable {
            let _ = horon_agent_platform::fs::sync_parent_directory(path);
        }

        Ok(())
    })();

    if result.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }

    result
}

pub enum StorageRecoveryEvent<'a> {
    CorruptPrimary {
        path: &'a Path,
        error: &'a serde_json::Error,
    },
    RecoveredFromBackup {
        backup_path: &'a Path,
    },
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    read_json_with_recovery_handler(path, |event| match event {
        StorageRecoveryEvent::CorruptPrimary { path, error } => {
            eprintln!("Corrupt JSON at {}, trying backup: {}", path.display(), error);
        }
        StorageRecoveryEvent::RecoveredFromBackup { backup_path } => {
            eprintln!("Recovered from backup: {}", backup_path.display());
        }
    })
}

pub fn read_json_with_recovery_handler<T, F>(path: &Path, mut on_recovery: F) -> Result<T>
where
    T: DeserializeOwned,
    F: FnMut(StorageRecoveryEvent<'_>),
{
    // Refuse FIFOs, sockets, device nodes, and directories before opening so a
    // stray named pipe under HORON_HOME can never hang the daemon or CLI.
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(anyhow::anyhow!(
            "Refusing to read non-regular JSON file at {}",
            path.display()
        ));
    }
    let data = std::fs::read_to_string(path)?;
    match serde_json::from_str(&data) {
        Ok(val) => Ok(val),
        Err(e) => {
            let bak_path = path.with_extension("bak");
            if std::fs::metadata(&bak_path).is_ok_and(|meta| meta.is_file()) {
                on_recovery(StorageRecoveryEvent::CorruptPrimary { path, error: &e });
                let bak_data = std::fs::read_to_string(&bak_path)?;
                match serde_json::from_str(&bak_data) {
                    Ok(val) => {
                        on_recovery(StorageRecoveryEvent::RecoveredFromBackup { backup_path: &bak_path });
                        let _ = std::fs::copy(&bak_path, path);
                        Ok(val)
                    }
                    Err(bak_err) => Err(anyhow::anyhow!(
                        "Corrupt JSON at {} ({}), backup also corrupt ({})",
                        path.display(),
                        e,
                        bak_err
                    )),
                }
            } else {
                Err(anyhow::anyhow!("Corrupt JSON at {}: {}", path.display(), e))
            }
        }
    }
}

/// Fast append of a single JSON value followed by a newline.
/// Intended for append-only journals where per-write fsync is not required.
///
/// The entire line (value + trailing newline) is serialized into one buffer
/// and appended with a single `write_all`. Streaming the serializer straight
/// into the file issued many small writes, so a concurrent reader (or a
/// process killed mid-append) could observe a torn half-line, and two
/// concurrent appenders could interleave fragments. A single `O_APPEND` write
/// of the complete line keeps each journal line intact.
pub fn append_json_line_fast<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
    }

    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    let mut file = horon_agent_platform::fs::open_owner_only_append(path)?;
    file.write_all(&line)?;
    Ok(())
}

/// Open or create `path` for append writes with owner-only (`0o600` / `0o700`) permissions.
pub fn open_owner_only_append(path: &Path) -> Result<std::fs::File> {
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
    }
    Ok(horon_agent_platform::fs::open_owner_only_append(path)?)
}

#[cfg(test)]
mod env_file_tests {
    use super::*;

    #[test]
    fn env_upsert_rejects_key_and_value_injection() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("provider.env");

        assert!(upsert_env_file_value(&path, "SAFE_KEY", Some("safe-value")).is_ok());
        assert_eq!(
            std::fs::read_to_string(&path).expect("saved env"),
            "SAFE_KEY=safe-value\n"
        );
        assert!(upsert_env_file_value(&path, "SAFE_KEY\nINJECTED", Some("x")).is_err());
        assert!(upsert_env_file_value(&path, "SAFE_KEY", Some("x\nINJECTED=y")).is_err());
        assert!(upsert_env_file_value(&path, "BAD=KEY", Some("x")).is_err());
        assert_eq!(
            std::fs::read_to_string(&path).expect("unchanged env"),
            "SAFE_KEY=safe-value\n"
        );

        let link = temp.path().join("link.env");
        if horon_agent_platform::fs::symlink_file(&path, &link).is_ok() {
            let err = read_secret_text(&link).expect_err("symlink env file must be rejected");
            assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
            assert!(upsert_env_file_value(&link, "SAFE_KEY", Some("v")).is_err());
        }

        let fifo = temp.path().join("fifo.env");
        if std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .is_ok_and(|s| s.success() && fifo.exists())
        {
            let err = read_secret_text(&fifo).expect_err("FIFO env file must be rejected without blocking");
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
            assert!(upsert_env_file_value(&fifo, "SAFE_KEY", Some("v")).is_err());
        }
    }
}
