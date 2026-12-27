//! `reflect` tool for `mnemopi` and `hindsight` memory backends.

use super::{Tool, ToolContext, ToolOutput};
use crate::memory_backends;
use anyhow::{Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

pub struct MemoryReflectTool;

impl MemoryReflectTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReflectInput {
    #[serde(default, rename = "intent")]
    _intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    query: String,
    #[serde(default)]
    context: Option<String>,
}

#[async_trait]
impl Tool for MemoryReflectTool {
    fn name(&self) -> &str {
        "reflect"
    }

    fn description(&self) -> &str {
        "Synthesize an answer from stored memories in the active memory backend."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "query": { "type": "string", "description": "Question to synthesize from stored memories." },
                "context": { "type": "string", "description": "Optional extra context for reflection." }
            },
            "required": ["query"]
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let parsed: ReflectInput = serde_json::from_value(input)?;
        if parsed.query.trim().is_empty() {
            bail!("reflect requires a non-empty `query`");
        }
        let wd = ctx.working_dir.as_ref().map(|p| p.to_string_lossy().to_string());
        let mem_ctx = memory_backends::session_context_for_tool(&ctx.session_id, None, wd.as_deref());
        let config = crate::config::config();
        let answer = memory_backends::tool_reflect(&mem_ctx, config, &parsed.query, parsed.context.as_deref()).await?;
        Ok(ToolOutput::new(answer))
    }
}
