//! Correct, forget or invalidate a stored Mnemopi memory by ID.

use super::{Tool, ToolContext, ToolOutput};
use crate::memory_backends;
use anyhow::{Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

pub struct MemoryEditTool;

impl MemoryEditTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MemoryEditInput {
    #[serde(default, rename = "intent")]
    _intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    id: String,
    op: String,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    veracity: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

#[async_trait]
impl Tool for MemoryEditTool {
    fn name(&self) -> &str {
        "memory_edit"
    }

    fn description(&self) -> &str {
        "Update, forget, or invalidate a Mnemopi memory or fact by ID. Read the full entry with `read memory://<id>` before updating. Changing the source also affects linked memories and derived facts."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "id": { "type": "string", "description": "Memory ID (from recall or memory://)." },
                "op": { "type": "string", "enum": ["update", "forget", "invalidate"] },
                "content": { "type": "string", "description": "Replacement content when op is `update`." },
                "tags": { "type": "array", "items": { "type": "string" } },
                "veracity": { "type": "string", "enum": ["stated", "inferred", "imported", "tool", "unknown"] },
                "reason": { "type": "string", "description": "Optional reason annotation when op is `invalidate`." }
            },
            "required": ["id", "op"]
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let parsed: MemoryEditInput = serde_json::from_value(input)?;
        if parsed.id.trim().is_empty() {
            bail!("memory_edit requires a non-empty `id`");
        }
        let wd = ctx.working_dir.as_ref().map(|p| p.to_string_lossy().to_string());
        let mem_ctx = memory_backends::session_context_for_tool(&ctx.session_id, None, wd.as_deref());
        let config = crate::config::config();
        let outcome = memory_backends::tool_memory_edit(
            &mem_ctx,
            config,
            memory_backends::MemoryEditRequest {
                id: parsed.id.trim(),
                op: &parsed.op,
                content: parsed.content.as_deref(),
                tags: parsed.tags.as_deref(),
                veracity: parsed.veracity.as_deref(),
                reason: parsed.reason.as_deref(),
            },
        )
        .await?;
        let meta = serde_json::to_value(&outcome)?;
        if outcome.status == "not_editable" {
            bail!("{}", outcome.message);
        }
        Ok(ToolOutput::new(outcome.message).with_metadata(meta))
    }
}
