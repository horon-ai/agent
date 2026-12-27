//! `recall` tool for `mnemopi` and `hindsight` memory backends.

use super::{Tool, ToolContext, ToolOutput};
use crate::memory_backends;
use anyhow::{Result, bail};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

pub struct MemoryRecallTool;

impl MemoryRecallTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecallInput {
    #[serde(default, rename = "intent")]
    _intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    query: String,
    #[serde(default)]
    limit: Option<usize>,
}

#[async_trait]
impl Tool for MemoryRecallTool {
    fn name(&self) -> &str {
        "recall"
    }

    fn description(&self) -> &str {
        "Search stored memories in the active memory backend. Mnemopi previews clip at 500 chars; read full entries via `read memory://<id>`."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "query": { "type": "string", "description": "Search query for relevant stored memories." },
                "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
            },
            "required": ["query"]
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let parsed: RecallInput = serde_json::from_value(input)?;
        if parsed.query.trim().is_empty() {
            bail!("recall requires a non-empty `query`");
        }
        let wd = ctx.working_dir.as_ref().map(|p| p.to_string_lossy().to_string());
        let mem_ctx = memory_backends::session_context_for_tool(&ctx.session_id, None, wd.as_deref());
        let config = crate::config::config();
        let hits = memory_backends::tool_recall(&mem_ctx, config, &parsed.query, parsed.limit).await?;
        let body = if hits.is_empty() {
            "No matching memories found.".to_string()
        } else {
            let mut lines = Vec::with_capacity(hits.len());
            for hit in &hits {
                let tags = if hit.tags.is_empty() {
                    String::new()
                } else {
                    format!(" tags=[{}]", hit.tags.join(", "))
                };
                lines.push(format!(
                    "- [{} | {} | {} | score={:.3}{}] {}",
                    hit.id, hit.kind, hit.bank, hit.score, tags, hit.preview
                ));
            }
            lines.join("\n")
        };
        Ok(ToolOutput::new(body).with_metadata(json!({ "count": hits.len(), "hits": hits })))
    }
}
