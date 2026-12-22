//! `[sandbox]` section of the config: confinement of the processes the model
//! starts.

use serde::{Deserialize, Serialize};

/// What the shells, monitors, kernels and debuggers a model starts may change and
/// reach. The operating system enforces it for the process and its children.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SandboxConfig {
    /// Confine them. Off by default. Where the operating system cannot do it,
    /// their commands are refused while this is on.
    pub enabled: bool,
    /// Whether they reach the network. On by default.
    pub network: bool,
    /// Folders they may write besides the workspace, its added directories and
    /// the temporary folders. `~/` is the home folder.
    pub writable: Vec<String>,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            network: true,
            writable: Vec::new(),
        }
    }
}

impl SandboxConfig {
    /// The limits in one sentence for the model, or `None` while they are off.
    pub fn notice(&self) -> Option<&'static str> {
        match (self.enabled, self.network) {
            (false, _) => None,
            (true, true) => Some(
                "commands may write only in the working directory, its additional directories, temporary folders and the folders `[sandbox] writable` lists",
            ),
            (true, false) => Some(
                "commands may write only in the working directory, its additional directories, temporary folders and the folders `[sandbox] writable` lists, and they have no network",
            ),
        }
    }
}
