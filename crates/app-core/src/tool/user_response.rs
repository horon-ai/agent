//! User-facing Markdown responses rendered inline by Desktop from tool input.
use super::{Tool, ToolContext, ToolOutput};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) struct UserResponseTool;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    content: String,
    title: Option<String>,
    #[serde(rename = "intent")]
    _intent: Option<String>,
    #[serde(rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
}

#[async_trait]
impl Tool for UserResponseTool {
    fn name(&self) -> &str {
        "user_response"
    }

    fn description(&self) -> &str {
        "Respond to the user with Markdown rendered inline in HoronAgent Desktop. Use this for user-visible answers, explanations, and completion summaries. Put the full response in content, with an optional title. Do not duplicate this response in a normal assistant message."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "content": {"type": "string", "description": "The complete user-visible response as Markdown."},
                "title": {"type": "string", "description": "Optional response heading."},
                "intent": super::intent_schema_property()
            },
            "required": ["content"]
        })
    }

    async fn execute(&self, input: Value, _ctx: ToolContext) -> Result<ToolOutput> {
        let input: Input = serde_json::from_value(input)?;
        let mut output = ToolOutput::new(input.content);
        output.title = input.title;
        Ok(output)
    }
}
