//! Which of `edit`'s two forms a call uses.
//!
//! `[tools] edit_mode` picks the form `edit` is advertised with, but the tool
//! accepts both whatever the mode, so a stored session, a mode switch, or a
//! call to the former `hashline_edit` name still edits. The form is read from
//! the fields a call fills.

use crate::config::EditMode;
use anyhow::Result;
use serde_json::Value;

/// The fields only the replace form has; any of them selects it.
const REPLACE_FIELDS: &[&str] = &["edits", "old_string", "new_string"];

/// The mode `[tools] edit_mode` (or its legacy switch) selects.
pub(super) fn configured_mode() -> EditMode {
    crate::config::config().tools.edit_mode()
}

/// Whether a call fills `field`. A client that fills every field sends `null`,
/// `""`, `false`, or `[]` for the ones it does not use, so none of those count.
fn fills(input: &Value, field: &str) -> bool {
    match input.get(field) {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Array(items)) => !items.is_empty(),
        Some(_) => true,
    }
}

/// The form one call uses, read from the fields it fills. A call that fills
/// neither form's fields takes the configured mode, so it gets that form's
/// own "missing field" error.
pub(super) fn call_form(input: &Value) -> Result<EditMode> {
    let hashline = super::hashline_edit::FIELDS.iter().any(|field| fills(input, field));
    let replace = REPLACE_FIELDS.iter().any(|field| fills(input, field));
    match (hashline, replace) {
        (true, true) => Err(anyhow::anyhow!(
            "Use one edit form per call: anchored `ops` (with optional `move_to` or `delete`), or `old_string`/`new_string`/`edits`, not both."
        )),
        (true, false) => Ok(EditMode::Hashline),
        (false, true) => Ok(EditMode::Replace),
        (false, false) => Ok(configured_mode()),
    }
}
