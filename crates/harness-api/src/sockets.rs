//! Socket path resolution shared by every harness API client and the bridge.
//!
//! This lives in the API crate on purpose. It used to be duplicated in the
//! bridge and external clients, where separate copies could disagree: the bridge
//! resolved `$XDG_RUNTIME_DIR` while the desktop always looked in
//! `~/.horon`. The result was a desktop app that could never connect even
//! with a healthy bridge running. One definition, used by both sides, makes
//! that class of bug impossible.
//!
//! The rules match `horon-agent-storage::runtime_dir` so the API socket always lands
//! beside the daemon socket it bridges to.

use std::path::PathBuf;

/// Runtime directory holding the daemon and API sockets.
pub fn runtime_dir() -> PathBuf {
    // Set but blank is unset: it would name the working directory or a folder called ` `.
    for key in ["HORON_AGENT_RUNTIME_DIR", "XDG_RUNTIME_DIR"] {
        if let Some(dir) = std::env::var_os(key).filter(|v| !v.to_string_lossy().trim().is_empty()) {
            return PathBuf::from(dir);
        }
    }
    // macOS hands every session a private temporary directory; the other
    // systems share one and the discriminator below keeps users apart.
    if let Some(dir) = horon_agent_platform::paths::user_runtime_dir() {
        return dir;
    }
    fallback_runtime_dir()
}

fn fallback_runtime_dir() -> PathBuf {
    std::env::temp_dir().join(format!(
        "horon-agent-{}",
        horon_agent_platform::paths::user_discriminator()
    ))
}

/// Path of the versioned harness API socket. `HORON_AGENT_API_SOCKET` overrides it.
pub fn api_socket_path() -> PathBuf {
    if let Ok(custom) = std::env::var("HORON_AGENT_API_SOCKET") {
        return PathBuf::from(custom);
    }
    runtime_dir().join("horon-agent-api.sock")
}

/// Path of the internal daemon socket the bridge translates onto.
/// `HORON_AGENT_SOCKET` overrides it.
pub fn legacy_socket_path() -> PathBuf {
    if let Ok(custom) = std::env::var("HORON_AGENT_SOCKET") {
        return PathBuf::from(custom);
    }
    runtime_dir().join("horon-agent.sock")
}
