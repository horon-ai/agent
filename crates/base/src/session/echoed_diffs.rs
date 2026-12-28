//! Leaves the unified diff of an edit out of what the model is sent.
//!
//! `write`, `edit` and the patch tools end their result with a `File diff:`
//! block that clients draw. The model wrote that text itself, in the call right
//! before it, and the result already says what changed in short. Sent along, the
//! block doubles or triples the size of every edit in every later request.

use crate::message::ContentBlock;
use horon_agent_tool_types::resolve_tool_name;
use std::collections::HashMap;

const OPENING: &str = "\n\nFile diff:\n```diff\n";
const CLOSING: &str = "```\n";
/// How `batch` heads the result of each call in it.
const SECTION: &str = "\n--- [";

/// Tools whose input spells out the change. `replace`, `ast_edit` and `lsp` are
/// not among them: there the diff is the first time the model sees the result.
fn wrote_it_out(tool: &str) -> bool {
    matches!(resolve_tool_name(tool), "write" | "edit" | "apply_patch")
}

/// Drop the diff blocks from the results of such calls.
pub(super) fn leave_out(contents: &mut [&mut Vec<ContentBlock>]) {
    let mut calls: HashMap<String, String> = HashMap::new();
    for content in contents {
        for block in content.iter_mut() {
            match block {
                ContentBlock::ToolUse { id, name, input, .. } => {
                    let tool = match name.as_str() {
                        "toolbox" => input["tool"].as_str().unwrap_or(""),
                        name => name,
                    };
                    if wrote_it_out(tool) || tool == "batch" {
                        calls.insert(id.clone(), tool.to_string());
                    }
                }
                ContentBlock::ToolResult {
                    tool_use_id, content, ..
                } => {
                    if content.contains(OPENING)
                        && let Some(tool) = calls.get(tool_use_id)
                    {
                        *content = without_diffs(content, tool);
                    }
                }
                _ => {}
            }
        }
    }
}

fn without_diffs(text: &str, tool: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, block)) = rest.split_once(OPENING) {
        kept.push_str(before);
        let tool = if tool == "batch" { section_tool(&kept) } else { tool };
        rest = match after_block(block) {
            Some(after) if wrote_it_out(tool) => {
                kept.push('\n');
                after
            }
            _ => {
                kept.push_str(OPENING);
                block
            }
        };
    }
    kept.push_str(rest);
    kept
}

/// The tool whose result `shown`, the text of a `batch` so far, ends in.
fn section_tool(shown: &str) -> &str {
    shown
        .rsplit_once(SECTION)
        .or_else(|| shown.split_once(SECTION.trim_start()))
        .and_then(|(_, header)| header.split_once("] "))
        .and_then(|(_, header)| header.split_once(" ---"))
        .map_or("", |(tool, _)| tool)
}

/// What follows the diff that `block` starts with.
///
/// Every line of a diff has a sign or a header in front, so the first line that
/// is only a fence ends it, whatever the changed file holds.
fn after_block(block: &str) -> Option<&str> {
    let mut offset = 0;
    for line in block.split_inclusive('\n') {
        offset += line.len();
        if line == CLOSING {
            return Some(&block[offset..]);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DIFF: &str = "\n\nFile diff:\n```diff\n--- a/n.md\n+++ b/n.md\n@@ -1 +1,2 @@\n-one\n+```\n+two\n```\n";

    fn sent(tool: &str, input: serde_json::Value, result: &str) -> String {
        let mut call = vec![ContentBlock::ToolUse {
            id: "c".to_string(),
            name: tool.to_string(),
            input,
            thought_signature: None,
        }];
        let mut answer = vec![ContentBlock::tool_result("c", result, None)];
        leave_out(&mut [&mut call, &mut answer]);
        match answer.remove(0) {
            ContentBlock::ToolResult { content, .. } => content,
            _ => panic!("a result stays a result"),
        }
    }

    #[test]
    fn an_edit_is_sent_without_the_diff_that_clients_draw() {
        let result = format!("Edited n.md{DIFF}");
        for tool in ["edit", "write", "apply_patch", "multiedit"] {
            assert_eq!(sent(tool, json!({}), &result), "Edited n.md\n");
        }
        assert_eq!(sent("toolbox", json!({"tool": "edit"}), &result), "Edited n.md\n");
        assert_eq!(
            sent("edit", json!({}), &format!("{result}\nnext note")),
            "Edited n.md\n\nnext note"
        );
    }

    #[test]
    fn a_diff_the_model_has_not_seen_is_kept() {
        let result = format!("Replaced 1 match{DIFF}");
        for tool in ["replace", "bash", "read"] {
            assert_eq!(sent(tool, json!({}), &result), result);
        }
        let open_ended = "Edited\n\nFile diff:\n```diff\n+one\n";
        assert_eq!(sent("edit", json!({}), open_ended), open_ended);
    }

    #[test]
    fn each_call_of_a_batch_is_judged_by_its_own_tool() {
        let result =
            format!("--- [1] write ---\nCreated n.md{DIFF}\n\n--- [2] replace ---\nReplaced{DIFF}\n\nCompleted");
        assert_eq!(
            sent("batch", json!({}), &result),
            format!("--- [1] write ---\nCreated n.md\n\n\n--- [2] replace ---\nReplaced{DIFF}\n\nCompleted")
        );
    }
}
