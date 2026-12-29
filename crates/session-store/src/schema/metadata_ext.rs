//! Extension helpers on [`SessionMetadata`].

use super::SessionMetadata;
use serde_json::Value;

impl SessionMetadata {
    /// An entry this build stores where older builds carry it through untouched.
    pub fn extension(&self, key: &str) -> Option<&Value> {
        self.legacy_extensions.get(key)
    }

    /// Replace one extension entry with whatever `other` carries for `key`.
    pub fn copy_extension_from(&mut self, key: &str, other: &Self) {
        match other.legacy_extensions.get(key) {
            Some(value) => {
                self.legacy_extensions.insert(key.to_string(), value.clone());
            }
            None => {
                self.legacy_extensions.remove(key);
            }
        }
    }
}
