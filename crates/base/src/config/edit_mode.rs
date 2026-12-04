//! `[tools] edit_mode`: which form the `edit` tool is advertised with.

use super::{LoadMode, ToolConfig};
use serde::{Deserialize, Serialize};

/// The tool hashline editing used to be, before it became an `edit` mode.
pub const FORMER_HASHLINE_EDIT_TOOL: &str = "hashline_edit";

/// Which form the `edit` tool advertises.
///
/// The tool accepts both forms whatever the mode, telling them apart by the
/// fields a call names, so a stored session or a model that kept the other
/// form still edits. The mode decides the schema and description the model is
/// sent, and whether `read` emits hashline anchors by default.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EditMode {
    /// Replace line spans named by the anchors `read` emits (default).
    #[default]
    Hashline,
    /// Replace exact `old_string` text with `new_string`.
    Replace,
}

impl EditMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hashline => "hashline",
            Self::Replace => "replace",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "hashline" => Some(Self::Hashline),
            "replace" => Some(Self::Replace),
            _ => None,
        }
    }
}

impl ToolConfig {
    /// The form the `edit` tool advertises.
    ///
    /// An explicit `edit_mode` wins. Otherwise a configuration that turned the
    /// former `hashline_edit` tool off keeps the exact-replacement form it had,
    /// and every other configuration gets `hashline`.
    pub fn edit_mode(&self) -> EditMode {
        if let Some(mode) = self.edit_mode {
            return mode;
        }
        let is_former = |name: &str| name.trim().trim_matches('"') == FORMER_HASHLINE_EDIT_TOOL;
        let former_off = !self.hashline_edit
            || self.disabled.iter().any(|name| is_former(name))
            || self
                .load_mode
                .iter()
                .any(|(name, mode)| *mode == LoadMode::Off && is_former(name));
        if former_off {
            EditMode::Replace
        } else {
            EditMode::Hashline
        }
    }
}
