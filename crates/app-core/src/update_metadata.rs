//! On-disk state shared by every horon-agent process that checks for updates.
//!
//! Update checks are cheap but rate limited, and several horon-agent processes can run
//! on one machine at once, so the cadence and backoff state live in a single
//! metadata file rather than per-process memory.

use super::UPDATE_CHECK_INTERVAL;
use crate::storage;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

/// Prefix for atomic temp files written beside `update_metadata.json`, so
/// orphaned temp files left by an abrupt process kill can be identified and
/// cleaned up without touching unrelated files in `$HORON_HOME`.
const TEMP_FILE_PREFIX: &str = ".update_metadata.tmp-";

/// Age after which an orphaned update-metadata temp file is safe to remove.
const STALE_TEMP_FILE_AGE: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateMetadata {
    pub last_check: SystemTime,
    pub installed_version: Option<String>,
    pub installed_from: Option<String>,
    /// When set, automatic update checks are suppressed until this time
    /// because GitHub reported the API rate limit was exhausted. Shared via
    /// the metadata file so every horon-agent process on the machine backs off, not
    /// just the one that saw the 403.
    #[serde(default)]
    pub rate_limited_until: Option<SystemTime>,
    /// Last `releases/latest` response with its ETag, so repeat checks send a
    /// conditional request and an unchanged release costs a cheap 304.
    #[serde(default)]
    pub latest_release_cache: Option<CachedRelease>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedRelease {
    pub url: String,
    pub etag: String,
    pub release: horon_agent_update_core::GitHubRelease,
}

impl Default for UpdateMetadata {
    fn default() -> Self {
        Self {
            last_check: SystemTime::UNIX_EPOCH,
            installed_version: None,
            installed_from: None,
            latest_release_cache: None,
            rate_limited_until: None,
        }
    }
}

impl UpdateMetadata {
    pub fn load() -> Result<Self> {
        let path = metadata_path()?;
        if path.exists() {
            let content = fs::read_to_string(&path)?;
            Ok(serde_json::from_str(&content)?)
        } else {
            Ok(Self::default())
        }
    }

    /// Load update metadata, recovering with defaults if the stored JSON is
    /// truncated or corrupted while still propagating real filesystem errors.
    pub fn load_or_recover() -> Result<Self> {
        let path = metadata_path()?;
        if !path.exists() {
            return Ok(Self::default());
        }
        let content = fs::read_to_string(&path)?;
        match serde_json::from_str(&content) {
            Ok(metadata) => Ok(metadata),
            Err(error) => {
                crate::logging::warn(&format!(
                    "update: resetting unreadable metadata at {}: {error}",
                    path.display()
                ));
                Ok(Self::default())
            }
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = metadata_path()?;
        let parent = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("update metadata path has no parent directory"))?;
        fs::create_dir_all(parent)?;
        prune_stale_temp_files(parent, STALE_TEMP_FILE_AGE);
        let previous_permissions = match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => Some(metadata.permissions()),
            Ok(_) => anyhow::bail!("update metadata is not a regular file"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let content = serde_json::to_string_pretty(self)?;
        let mut temporary = tempfile::Builder::new().prefix(TEMP_FILE_PREFIX).tempfile_in(parent)?;
        use std::io::Write;
        temporary.write_all(content.as_bytes())?;
        if let Some(permissions) = previous_permissions {
            temporary.as_file().set_permissions(permissions)?;
        }
        temporary.as_file().sync_all()?;
        temporary.persist(&path).map_err(|error| error.error)?;
        Ok(())
    }

    pub fn should_check(&self) -> bool {
        if self.rate_limited_backoff_remaining().is_some() {
            return false;
        }
        match self.last_check.elapsed() {
            Ok(elapsed) => elapsed > UPDATE_CHECK_INTERVAL,
            Err(_) => true,
        }
    }

    /// Reserve the current check window before any network I/O, so a failed
    /// check and concurrently launched processes all wait UPDATE_CHECK_INTERVAL.
    pub fn claim_check() -> bool {
        let mut metadata = Self::load().unwrap_or_default();
        if !metadata.should_check() {
            return false;
        }
        metadata.last_check = SystemTime::now();
        if let Err(error) = metadata.save() {
            crate::logging::warn(&format!("update: could not record check time: {error:#}"));
        }
        true
    }

    /// Remaining rate-limit backoff, if an earlier check was rate limited and
    /// the backoff window has not elapsed yet.
    pub fn rate_limited_backoff_remaining(&self) -> Option<Duration> {
        let until = self.rate_limited_until?;
        until
            .duration_since(SystemTime::now())
            .ok()
            .filter(|remaining| !remaining.is_zero())
    }
}

fn prune_stale_temp_files(parent: &std::path::Path, max_age: Duration) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with(TEMP_FILE_PREFIX) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        let Ok(age) = modified.elapsed() else {
            continue;
        };
        if age >= max_age
            && let Err(error) = fs::remove_file(entry.path())
            && error.kind() != std::io::ErrorKind::NotFound
        {
            crate::logging::debug(&format!(
                "update_metadata: failed to prune stale temp file {}: {error}",
                entry.path().display()
            ));
        }
    }
}

pub(super) fn metadata_path() -> Result<PathBuf> {
    Ok(storage::horon_agent_dir()?.join("update_metadata.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_check_reserves_the_window() {
        let _guard = crate::storage::lock_test_env();
        let previous = std::env::var_os("HORON_HOME");
        let temp = tempfile::TempDir::new().expect("create temp dir");
        horon_agent_base::env::set_var("HORON_HOME", temp.path());

        let first = UpdateMetadata::claim_check();
        let second = UpdateMetadata::claim_check();

        match previous {
            Some(value) => horon_agent_base::env::set_var("HORON_HOME", value),
            None => horon_agent_base::env::remove_var("HORON_HOME"),
        }
        assert!(first, "an empty metadata file must allow the first check");
        assert!(!second, "the first claim must block a second check in the same window");
    }

    #[test]
    fn save_prunes_stale_temp_files_and_keeps_unrelated_files() {
        let _guard = crate::storage::lock_test_env();
        let previous = std::env::var_os("HORON_HOME");
        let temp = tempfile::TempDir::new().expect("create temp dir");
        horon_agent_base::env::set_var("HORON_HOME", temp.path());

        let stale = temp.path().join(".update_metadata.tmp-old123");
        let unrelated = temp.path().join("keep-me.txt");
        fs::write(&stale, b"partial").expect("write stale temp file");
        fs::write(&unrelated, b"keep").expect("write unrelated file");
        let old_time = SystemTime::now() - Duration::from_secs(10 * 60);
        fs::File::options()
            .write(true)
            .open(&stale)
            .expect("open stale")
            .set_modified(old_time)
            .expect("backdate stale file");

        UpdateMetadata::default().save().expect("save metadata");

        match previous {
            Some(value) => horon_agent_base::env::set_var("HORON_HOME", value),
            None => horon_agent_base::env::remove_var("HORON_HOME"),
        }
        assert!(!stale.exists(), "stale orphaned temp file should be removed");
        assert!(unrelated.exists(), "unrelated files must remain untouched");
        assert!(temp.path().join("update_metadata.json").exists());
    }
}
