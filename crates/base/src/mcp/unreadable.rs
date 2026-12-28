//! MCP config files that exist and could not be used.
//!
//! A file with a syntax error contributes no servers, which looks the same as
//! having configured none. What went wrong is kept here for whoever lists them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

static FILES: Mutex<BTreeMap<PathBuf, String>> = Mutex::new(BTreeMap::new());

fn files() -> MutexGuard<'static, BTreeMap<PathBuf, String>> {
    FILES.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What the last read of each config file that failed had to say.
pub fn unreadable_configs() -> Vec<(PathBuf, String)> {
    files().iter().map(|(path, why)| (path.clone(), why.clone())).collect()
}

/// Record how reading `path` went. A file that failed counts as an empty one.
pub(super) fn keep<T: Default>(path: &Path, result: anyhow::Result<T>) -> T {
    match result {
        Ok(value) => {
            files().remove(path);
            value
        }
        Err(error) => {
            crate::logging::warn(&format!("MCP: cannot parse {}: {error}", path.display()));
            files().insert(path.to_path_buf(), error.to_string());
            T::default()
        }
    }
}

/// Parse a JSON config. Editors on Windows may put a byte order mark first.
pub(super) fn json<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> anyhow::Result<T> {
    Ok(serde_json::from_slice(
        bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::McpConfig;

    #[test]
    fn a_marked_file_is_read_and_a_broken_one_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mcp.json");
        std::fs::write(&path, "\u{feff}{\"mcpServers\":{\"one\":{\"command\":\"true\"}}}").unwrap();
        assert!(McpConfig::load_from_file(&path).unwrap().servers.contains_key("one"));

        let named = || unreadable_configs().into_iter().find(|(file, _)| *file == path);
        std::fs::write(&path, "{\"mcpServers\":{},}").unwrap();
        assert!(keep(&path, McpConfig::load_from_file(&path)).servers.is_empty());
        assert!(named().expect("the file is named").1.contains("line 1"));
        std::fs::write(&path, "{}").unwrap();
        keep(&path, McpConfig::load_from_file(&path));
        assert_eq!(named(), None);
    }
}
