//! The tool calls and results of a Codex transcript.

use crate::message::{ContentBlock, Role};
use serde_json::Value;

/// Whether a transcript line can hold a tool call or its result. It is asked
/// before the line is parsed: most lines are neither, and long.
pub(super) fn may_hold_a_tool(line: &str) -> bool {
    line.contains("_call\"") || line.contains("_call_output\"")
}

/// The call or the result that `item` records, and who said it.
pub(super) fn tool_block(item: &Value) -> Option<(Role, ContentBlock)> {
    let text = |field: &str| item[field].as_str().unwrap_or("");
    let call = |name: &str, input: Value| {
        let block = ContentBlock::ToolUse {
            id: text("call_id").to_string(),
            name: name.to_string(),
            input,
            thought_signature: None,
        };
        Some((Role::Assistant, block))
    };
    match item["type"].as_str()? {
        "function_call" => {
            let arguments = text("arguments");
            let input = serde_json::from_str(arguments).unwrap_or_else(|_| Value::from(arguments));
            call(text("name"), input)
        }
        "custom_tool_call" => call(text("name"), item["input"].clone()),
        "local_shell_call" => call("shell", item["action"].clone()),
        "function_call_output" | "custom_tool_call_output" | "local_shell_call_output" => {
            let (output, failed) = result(&item["output"]);
            let block = ContentBlock::tool_result(text("call_id"), &output, failed.then_some(true));
            Some((Role::User, block))
        }
        _ => None,
    }
}

/// What the tool said and whether it failed. Older versions of Codex wrap both
/// in JSON text.
fn result(output: &Value) -> (String, bool) {
    let wrapped = output.as_str().and_then(|text| {
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return None;
        };
        let text = value["output"].as_str()?.to_string();
        Some((text, value["metadata"]["exit_code"].as_i64().unwrap_or(0) != 0))
    });
    wrapped.unwrap_or_else(|| {
        let content = output.get("content").or_else(|| output.get("output")).unwrap_or(output);
        let failed = output["success"] == Value::Bool(false)
            || output["metadata"]["exit_code"].as_i64().is_some_and(|code| code != 0);
        (super::extract_text_from_json_value(content), failed)
    })
}
