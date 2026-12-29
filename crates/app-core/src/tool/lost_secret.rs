//! A call that would act on the placeholder of a hidden value in place of the
//! value.
//!
//! With `secrets_mode = "obfuscate"` the model works with placeholders and a
//! tool receives the real values. A session that is opened again has lost the
//! ones it read before, and a `write` would put the placeholder into the file
//! over the credential the user keeps there.

use super::{Tool, ToolContext, ToolEffects, ToolRejected, lifecycle, yield_result};
use crate::config::SecretsMode;
use serde_json::Value;

pub(super) fn refuse(
    tool: &dyn Tool,
    input: &Value,
    effects: ToolEffects,
    policy_on_self: bool,
    ctx: &ToolContext,
) -> Result<(), ToolRejected> {
    if !policy_on_self {
        return Ok(());
    }
    let resolved = tool.name();
    let acts = resolved == yield_result::YIELD_TOOL
        || effects.writes()
        || effects.appends()
        || effects.processes()
        || effects.networks();
    if !acts || crate::config::config().tools.secrets_mode != SecretsMode::Obfuscate {
        return Ok(());
    }
    if !crate::secrets::value_has_placeholder(input) {
        return Ok(());
    }
    let ui_only_intent = tool
        .parameters_schema()
        .get("properties")
        .and_then(Value::as_object)
        .and_then(|props| props.get("intent"))
        .is_none_or(|prop| *prop == super::intent_schema_property());
    let skip_top_key = ui_only_intent.then_some("intent");
    check_and_refuse((resolved, resolved), input, skip_top_key, ctx)
}

pub(crate) fn refuse_command(name: &str, input: &Value, ctx: &ToolContext) -> Result<(), ToolRejected> {
    if crate::config::config().tools.secrets_mode != SecretsMode::Obfuscate {
        return Ok(());
    }
    check_and_refuse((name, name), input, None, ctx)
}

fn check_and_refuse(
    names: (&str, &str),
    input: &Value,
    skip_top_key: Option<&str>,
    ctx: &ToolContext,
) -> Result<(), ToolRejected> {
    match crate::secrets::lost_placeholder_skipping(input, &ctx.session_id, skip_top_key) {
        Some(lost) => {
            lifecycle::blocked(names, input, ctx, "lost_secret", None);
            Err(ToolRejected(format!(
                "Nothing was done: {lost} stands for a value that was hidden from you, and this session does not have \
                 the value any more because it was opened again since. Read the file or run the command that showed it \
                 once more, then repeat this call unchanged."
            )))
        }
        None => Ok(()),
    }
}
