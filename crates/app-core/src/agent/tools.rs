use crate::message::{ContentBlock, ToolCall};
use crate::tool::ToolOutput;

/// `print!` for a turn. Standard output can close before the turn ends
/// (`horon run … | head`); that is an error to return, not a panic, so the run
/// still closes its session.
macro_rules! turn_print {
    ($($arg:tt)*) => {{
        let text = ::std::format!($($arg)*);
        ::std::io::Write::write_all(
            &mut ::std::io::stdout(),
            $crate::output_style::terminal_text(&text).as_bytes(),
        )?
    }};
}

/// `println!` for a turn; see `turn_print`.
macro_rules! turn_println {
    () => { ::std::io::Write::write_all(&mut ::std::io::stdout(), b"\n")? };
    ($($arg:tt)*) => {{
        let mut text = ::std::format!($($arg)*);
        text.push('\n');
        ::std::io::Write::write_all(
            &mut ::std::io::stdout(),
            $crate::output_style::terminal_text(&text).as_bytes(),
        )?
    }};
}

pub(super) use {turn_print, turn_println};

pub(super) const MAX_TOOL_OUTPUT_BYTES_FOR_HISTORY: usize = 512 * 1024;

pub(super) fn cap_tool_output_for_history(tool_name: &str, session_id: &str, mut output: ToolOutput) -> ToolOutput {
    if output.output.len() <= MAX_TOOL_OUTPUT_BYTES_FOR_HISTORY {
        return output;
    }
    output.output = history_cap_text(tool_name, session_id, &output.output);
    output.verdict = Some(crate::tool::ToolVerdict::after_cut(output.verdict));
    output
}

/// Apply the protocol ceiling to an SDK result and say what the cut did to it.
///
/// The verdict travels out with the text because a cut is a verdict: returning
/// only the text left the caller to state the provider's `ok` over a result the
/// protocol had just truncated, so the record said the whole output was there.
pub(super) fn cap_sdk_tool_content_for_history(
    tool_name: &str,
    session_id: &str,
    content: String,
    verdict: crate::tool::ToolVerdict,
) -> (String, crate::tool::ToolVerdict) {
    if content.len() <= MAX_TOOL_OUTPUT_BYTES_FOR_HISTORY {
        return (content, verdict);
    }
    (
        history_cap_text(tool_name, session_id, &content),
        crate::tool::ToolVerdict::after_cut(Some(verdict)),
    )
}

fn history_cap_text(tool_name: &str, session_id: &str, content: &str) -> String {
    let spilled = crate::artifacts::spill(session_id, tool_name, content, MAX_TOOL_OUTPUT_BYTES_FOR_HISTORY);
    format!(
        "{}\n\n[Tool output truncated by horon-agent: tool `{}` produced {} bytes; kept {} bytes of head and tail to protect the remote protocol, session history, and prompt cache. Read the artifact for the full output.]",
        spilled,
        tool_name,
        content.len(),
        MAX_TOOL_OUTPUT_BYTES_FOR_HISTORY,
    )
}

/// Build rendered side-pane images from a tool output's attached images.
///
/// This mirrors how `render_messages_and_images` derives images from persisted
/// session history (source = ToolResult), so live-streamed images match what a
/// later History reload would produce. `tool_name` and `tool_input` provide the
/// label fallback (e.g. the `read` tool's `file_path`); `tool_call_id` anchors
/// the image to its tool message in the transcript.
pub(super) fn tool_output_side_pane_images(
    tool_call_id: &str,
    tool_name: &str,
    tool_input: &serde_json::Value,
    output: &ToolOutput,
) -> Vec<horon_agent_session_types::RenderedImage> {
    if output.images.is_empty() {
        return Vec::new();
    }
    let fallback_label = tool_input
        .get("file_path")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    output
        .images
        .iter()
        .map(|img| horon_agent_session_types::RenderedImage {
            history_message_index: None,
            media_type: img.media_type.clone(),
            data: img.data.clone(),
            label: img
                .label
                .as_ref()
                .map(|label| label.trim().to_string())
                .filter(|label| !label.is_empty())
                .or_else(|| fallback_label.clone()),
            source: horon_agent_session_types::RenderedImageSource::ToolResult {
                tool_name: tool_name.to_string(),
            },
            anchor: Some(horon_agent_session_types::RenderedImageAnchor::ToolCall {
                id: tool_call_id.to_string(),
            }),
        })
        .collect()
}

/// Metadata key a tool sets to load deferred tool definitions into context.
/// Value: array of registry tool names (e.g. `mcp__github__create_issue`).
pub(crate) const TOOL_REFERENCES_METADATA_KEY: &str = "tool_references";

/// Tool names a tool output asks to load via provider-native tool references.
pub(crate) fn tool_output_references(output: &ToolOutput) -> Vec<String> {
    output
        .metadata
        .as_ref()
        .and_then(|meta| meta.get(TOOL_REFERENCES_METADATA_KEY))
        .and_then(|refs| refs.as_array())
        .map(|refs| {
            refs.iter()
                .filter_map(|name| name.as_str())
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn tool_output_to_content_blocks(tool_use_id: String, output: ToolOutput) -> Vec<ContentBlock> {
    let references = tool_output_references(&output);
    // A `post_tool_feedback` hook may have rewritten the text and asked for an
    // error flag or a reminder; the round reads all three from the output.
    let hook_says_error = crate::tool::post_tool_feedback::is_error(&output);
    let is_error = hook_says_error.then_some(true);
    let note = crate::tool::post_tool_feedback::note(&output);
    // The layer that produced this output already said what became of the
    // call; storing it here is what makes the verdict travel with the result
    // instead of being re-read from the text later. A hook that judged the
    // result an error after the fact outranks that statement, because the hook
    // read the text and the tool did not: leaving `ok` beside `is_error: true`
    // would give one record two answers.
    let verdict = if hook_says_error {
        Some(crate::tool::ToolVerdict::Failed)
    } else {
        output.verdict
    };
    let mut blocks = vec![ContentBlock::ToolResult {
        tool_use_id: tool_use_id.clone(),
        content: output.output,
        is_error,
        verdict,
    }];
    for img in output.images {
        blocks.push(ContentBlock::Image {
            media_type: img.media_type,
            data: img.data,
        });
        if let Some(label) = img.label.filter(|label| !label.trim().is_empty()) {
            blocks.push(ContentBlock::Text {
                text: format!("[Attached image associated with the preceding tool result: {}]", label),
                cache_control: None,
            });
        }
    }
    // References come last so image folding (which expects an image right
    // after its tool_result) is unaffected. Providers without native deferred
    // loading ignore them; the result text still names the tools.
    blocks.extend(references.into_iter().map(|tool_name| ContentBlock::ToolReference {
        tool_use_id: tool_use_id.clone(),
        tool_name,
    }));
    // The reminder comes last so it reads after the result and its images,
    // without disturbing the image that must stay right after its tool_result.
    if let Some(note) = note {
        blocks.push(ContentBlock::Text {
            text: format!("<system-reminder>\n{note}\n</system-reminder>"),
            cache_control: None,
        });
    }
    blocks
}

/// The only entry point history uses for a tool result.
///
/// Masking lives here rather than at each round site so a new round path cannot
/// append an unmasked credential to the transcript.
pub(super) fn tool_output_to_history_blocks(
    tool_use_id: String,
    output: ToolOutput,
    session_id: &str,
) -> Vec<ContentBlock> {
    let mode = crate::config::config().tools.secrets_mode;
    let mut output = output;
    output.output = crate::secrets::mask_for_history(&output.output, session_id, mode);
    tool_output_to_content_blocks(tool_use_id, output)
}

pub(super) fn format_tool_summary_line(tool: &ToolCall) -> String {
    let detail = match tool.name.as_str() {
        "bash" => tool.input.get("command").and_then(|v| v.as_str()).map(|cmd| {
            let short = if cmd.len() > 60 {
                format!("{}...", crate::util::truncate_str(cmd, 60))
            } else {
                cmd.to_string()
            };
            format!("$ {short}")
        }),
        "read" | "write" | "edit" | "replace" => tool
            .input
            .get("file_path")
            .and_then(|v| v.as_str())
            .map(ToString::to_string),
        "glob" | "grep" | "agentgrep" => tool
            .input
            .get("query")
            .or_else(|| tool.input.get("pattern"))
            .and_then(|v| v.as_str())
            .map(|pattern| format!("'{pattern}'")),
        "ls" => Some(
            tool.input
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or(".")
                .to_string(),
        ),
        _ => None,
    };
    match detail {
        Some(detail) => format!("[{}] {detail}", tool.name),
        None => format!("[{}]", tool.name),
    }
}

pub(super) fn print_tool_summary(tool: &ToolCall) -> std::io::Result<()> {
    turn_println!("\n{}", format_tool_summary_line(tool));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_blocks_mask_a_credential_when_obfuscation_is_on() {
        let _env_lock = crate::storage::lock_test_env();
        let home = tempfile::tempdir().expect("temp home");
        let previous_home = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", home.path());
        let config_path = crate::config::Config::path().expect("config path");
        std::fs::create_dir_all(config_path.parent().expect("config parent")).expect("config dir");
        std::fs::write(&config_path, "[tools]\nsecrets_mode = \"obfuscate\"\n").expect("write config");
        crate::config::invalidate_config_cache();

        let session_id = "tools-history-secret-test";
        let registration = crate::secrets::register_session_vault(session_id);
        let real = "ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123";
        let blocks = tool_output_to_history_blocks(
            "call_1".to_string(),
            ToolOutput::new(format!("token {real}")),
            session_id,
        );
        let rendered = format!("{blocks:?}");

        drop(registration);
        match previous_home {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
        crate::config::invalidate_config_cache();

        assert!(
            !rendered.contains(real),
            "history must not hold the credential: {rendered}"
        );
        assert!(rendered.contains("«SECRET:github:"), "{rendered}");
    }

    #[test]
    fn format_tool_summary_line_pairs_each_tool_name_with_its_own_target() {
        let make = |name: &str, input: serde_json::Value| ToolCall {
            id: "c1".to_string(),
            name: name.to_string(),
            input,
            intent: None,
            thought_signature: None,
        };
        assert_eq!(
            format_tool_summary_line(&make("write", serde_json::json!({"file_path": "created_한글.txt"}))),
            "[write] created_한글.txt"
        );
        assert_eq!(
            format_tool_summary_line(&make("agentgrep", serde_json::json!({"query": "한글"}))),
            "[agentgrep] '한글'"
        );
        assert_eq!(
            format_tool_summary_line(&make("bash", serde_json::json!({"command": "echo hi"}))),
            "[bash] $ echo hi"
        );
        assert_eq!(
            format_tool_summary_line(&make("apply_patch", serde_json::json!({}))),
            "[apply_patch]"
        );
    }
}
