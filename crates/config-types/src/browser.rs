//! `[browser]` section of the config: the browser the `browser` tool drives.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserConfig {
    /// Offer the tool. On by default; nothing starts before the first page.
    pub enabled: bool,
    /// The program to start: one of the Chromium family. Empty finds one that is
    /// installed.
    pub path: String,
}

impl Default for BrowserConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            path: String::new(),
        }
    }
}
