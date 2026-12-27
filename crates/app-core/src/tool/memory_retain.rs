//! `retain` tool for `mnemopi` and `hindsight` memory backends.

use super::{Tool, ToolContext, ToolOutput};
use crate::memory_backends::{self, RetainItem};
use anyhow::{Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

pub struct MemoryRetainTool;

impl MemoryRetainTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RetainInput {
    #[serde(default, rename = "intent")]
    _intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    #[serde(default)]
    items: Vec<RetainItem>,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    veracity: Option<String>,
}

#[async_trait]
impl Tool for MemoryRetainTool {
    fn name(&self) -> &str {
        "retain"
    }

    fn description(&self) -> &str {
        "Store durable facts, decisions, or preferences in the active searchable memory backend."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "content": { "type": "string", "description": "Single memory content to retain." },
                "context": { "type": "string", "description": "Optional context describing where the memory came from." },
                "tags": { "type": "array", "items": { "type": "string" } },
                "scope": { "type": "string", "enum": ["project", "global"], "description": "Target bank scope (global only when allowed by backend scoping)." },
                "veracity": { "type": "string", "enum": ["stated", "inferred", "imported", "tool", "unknown"] },
                "items": {
                    "type": "array",
                    "description": "Batch of memory items to retain.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "content": { "type": "string" },
                            "context": { "type": "string" },
                            "tags": { "type": "array", "items": { "type": "string" } },
                            "scope": { "type": "string", "enum": ["project", "global"] },
                            "veracity": { "type": "string", "enum": ["stated", "inferred", "imported", "tool", "unknown"] }
                        },
                        "required": ["content"]
                    }
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let parsed: RetainInput = serde_json::from_value(input)?;
        let mut items = parsed.items;
        if let Some(content) = parsed.content.filter(|s| !s.trim().is_empty()) {
            items.push(RetainItem {
                content,
                context: parsed.context,
                tags: parsed.tags,
                scope: parsed.scope,
                veracity: parsed.veracity,
            });
        }
        if items.is_empty() {
            bail!("retain requires non-empty `content` or `items`");
        }
        let wd = ctx.working_dir.as_ref().map(|p| p.to_string_lossy().to_string());
        let mem_ctx = memory_backends::session_context_for_tool(&ctx.session_id, None, wd.as_deref());
        let config = crate::config::config();
        let data = memory_backends::tool_retain(&mem_ctx, config, &items).await?;
        let text = serde_json::to_string_pretty(&data)?;
        Ok(ToolOutput::new(text).with_metadata(data))
    }
}
