//! A call that would act on the placeholder of a hidden value in place of the
//! value.
//!
//! With `secrets_mode = "obfuscate"` the model works with placeholders and a
//! tool receives the real values. A session that is opened again has lost the
//! ones it read before, and a `write` would put the placeholder into the file
//! over the credential the user keeps there.

use super::{ToolEffects, ToolRejected};
use crate::config::SecretsMode;
use serde_json::Value;

pub(super) fn refuse(input: &Value, effects: ToolEffects, session_id: &str) -> Result<(), ToolRejected> {
    let acts = effects.writes() || effects.appends() || effects.processes() || effects.networks();
    if !acts || crate::config::config().tools.secrets_mode != SecretsMode::Obfuscate {
        return Ok(());
    }
    match crate::secrets::lost_placeholder(input, session_id) {
        Some(lost) => Err(ToolRejected(format!(
            "Nothing was done: {lost} stands for a value that was hidden from you, and this session does not have \
             the value any more because it was opened again since. Read the file or run the command that showed it \
             once more, then repeat this call unchanged."
        ))),
        None => Ok(()),
    }
}
