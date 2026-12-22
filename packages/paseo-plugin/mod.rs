//! Install-time registration through Paseo's existing custom ACP provider
//! configuration. Neither a Paseo plugin install nor a daemon command is needed.
use serde_json::{Map, Value, json};
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::path::Path;

const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
enum Registration {
    Added,
    Preserved,
    Skipped,
}

fn read_bounded(file: &mut File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Paseo config is too large"));
    }
    Ok(bytes)
}

fn add_horon(bytes: &[u8], launcher: &str) -> Option<Vec<u8>> {
    let mut config = serde_json::from_slice::<Value>(bytes).ok()?;
    let agents = config.as_object_mut()?.entry("agents").or_insert_with(|| json!({}));
    let providers = agents.as_object_mut()?.entry("providers").or_insert_with(|| json!({}));
    let providers: &mut Map<String, Value> = providers.as_object_mut()?;
    if providers.contains_key("horon") {
        return None;
    }
    providers.insert(
        "horon".to_owned(),
        json!({"extends": "acp", "label": "Horon", "command": [launcher, "acp"]}),
    );
    let mut updated = serde_json::to_vec_pretty(&config).ok()?;
    updated.push(b'\n');
    Some(updated)
}

fn publish_if_unchanged(
    dir: &Path,
    config: &Path,
    metadata: &Metadata,
    before: &[u8],
    updated: &[u8],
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
        return Ok(Registration::Preserved);
    }
    temp.persist(config).map_err(|error| error.error)?;
    Ok(Registration::Added)
}

fn register_existing(dir: &Path, launcher: &Path) -> io::Result<Registration> {
    if !dir.is_absolute() || !launcher.is_absolute() || !launcher.is_file() {
        return Ok(Registration::Skipped);
    }
    let Some(launcher) = launcher.to_str() else {
        return Ok(Registration::Skipped);
    };
    if !matches!(fs::symlink_metadata(dir), Ok(meta) if meta.is_dir()) {
        return Ok(Registration::Skipped);
    }
    let config = dir.join("config.json");
    let stat = match fs::symlink_metadata(&config) {
        Ok(stat) if stat.is_file() => stat,
        Ok(_) => return Ok(Registration::Skipped),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Registration::Skipped),
        Err(error) => return Err(error),
    };
    if stat.len() > MAX_CONFIG_BYTES {
        return Ok(Registration::Preserved);
    }
    // Paseo does not publish a shared editor lock. Detect visible changes
    // immediately before atomic replacement instead of claiming compare-and-swap.
    let before = read_bounded(&mut File::open(&config)?)?;
    let Some(updated) = add_horon(&before, launcher) else {
        return Ok(Registration::Preserved);
    };
    publish_if_unchanged(dir, &config, &stat, &before, &updated)
}

/// Run only after the verified release activated its stable launcher.
pub(super) fn register_after_install() {
    if std::env::var_os("HORON_NO_PASEO").is_some()
        || std::env::var_os("HORON_NO_SETUP").is_some()
        || std::env::var_os("CI").is_some()
    {
        return;
    }
    let dir = std::env::var_os("PASEO_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| horon_agent_platform::paths::home_dir().map(|home| home.join(".paseo")));
    if let (Some(dir), Ok(launcher)) = (dir, crate::build::launcher_binary_path()) {
        match register_existing(&dir, &launcher) {
            Ok(Registration::Added) => {
                eprintln!("Registered Horon in Paseo. If Paseo is running, reload its daemon to apply the change.");
            }
            Ok(Registration::Preserved | Registration::Skipped) => {}
            Err(error) => {
                // Report only the kind: config may contain private URLs or credentials.
                eprintln!(
                    "Paseo configuration was not updated ({:?}). Horon was installed.",
                    error.kind()
                );
            }
        }
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
