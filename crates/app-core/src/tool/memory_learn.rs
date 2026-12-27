//! `learn` tool for `local`, `mnemopi`, and `hindsight` memory backends.
//!
//! Stores a durable lesson in the active backend (`local` -> `learned.md`,
//! `mnemopi`/`hindsight` -> `retain` with `lesson` tag) and optionally authors a
//! managed user skill via `super::skill::write_managed_skill_file`.

use super::{Tool, ToolContext, ToolOutput};
use crate::memory_backends;
use anyhow::{Result, bail, ensure};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_LESSON_CHARS: usize = 2_000;
const MAX_LESSON_CONTEXT_CHARS: usize = 400;

pub struct MemoryLearnTool;

impl MemoryLearnTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LearnSkillArgs {
    #[serde(default = "default_skill_action")]
    action: String,
    name: Option<String>,
    description: Option<String>,
    body: Option<String>,
}

fn default_skill_action() -> String {
    "create".to_string()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LearnInput {
    #[serde(default, rename = "intent")]
    _intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
    #[serde(default, alias = "lesson", alias = "content")]
    memory: Option<String>,
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    skill: Option<LearnSkillArgs>,
}

#[async_trait]
impl Tool for MemoryLearnTool {
    fn name(&self) -> &str {
        "learn"
    }

    fn description(&self) -> &str {
        "Save a concise durable lesson (up to 2000 chars) to the active memory backend, optionally paired with a managed skill."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "intent": super::intent_schema_property(),
                "memory": {
                    "type": "string",
                    "maxLength": MAX_LESSON_CHARS,
                    "description": "Concise lesson to remember across sessions (max 2000 chars)."
                },
                "context": {
                    "type": "string",
                    "maxLength": MAX_LESSON_CONTEXT_CHARS,
                    "description": "Optional short context for the lesson (max 400 chars)."
                },
                "scope": {
                    "type": "string",
                    "enum": ["project", "global"],
                    "description": "Target bank scope when supported by the active backend."
                },
                "skill": {
                    "type": "object",
                    "description": "Optional managed skill to create or update alongside the lesson.",
                    "properties": {
                        "action": { "type": "string", "enum": ["create", "update"] },
                        "name": { "type": "string" },
                        "description": { "type": "string" },
                        "body": { "type": "string" }
                    },
                    "required": ["name"]
                }
            },
            "required": ["memory"]
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let parsed: LearnInput = serde_json::from_value(input)?;
        let raw = parsed
            .memory
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("learn requires non-empty `memory` text"))?;
        ensure!(
            raw.chars().count() <= MAX_LESSON_CHARS,
            "Lesson exceeds {MAX_LESSON_CHARS} characters (got {}).",
            raw.chars().count()
        );
        let context = parsed.context.as_deref().map(str::trim).filter(|s| !s.is_empty());
        if let Some(c) = context {
            ensure!(
                c.chars().count() <= MAX_LESSON_CONTEXT_CHARS,
                "Lesson context exceeds {MAX_LESSON_CONTEXT_CHARS} characters (got {}).",
                c.chars().count()
            );
        }

        let wd = ctx.working_dir.as_ref().map(|p| p.to_string_lossy().to_string());
        let mem_ctx = memory_backends::session_context_for_tool(&ctx.session_id, None, wd.as_deref());
        let config = crate::config::config();
        if !config.autolearn.enabled {
            bail!("Autolearn is disabled (`[autolearn] enabled = false`).");
        }
        let data = memory_backends::tool_learn_lesson(&mem_ctx, config, raw, context, parsed.scope.as_deref()).await?;

        let mut text = format!("Saved lesson:\n{}", serde_json::to_string_pretty(&data)?);
        if let Some(skill) = parsed.skill {
            text.push('\n');
            if !super::skill::managed_skills_enabled() {
                text.push_str(
                    "Skill not written: managed skills are disabled. Set [tools] managed_skills = true to enable.",
                );
            } else if let Some(name) = skill.name.as_deref() {
                match super::skill::write_managed_skill_file(&skill.action, name, skill.description, skill.body) {
                    Ok(w) => text.push_str(&format!(
                        "{} managed skill '{}' at {}",
                        w.verb,
                        w.name,
                        w.path.display()
                    )),
                    Err(err) => text.push_str(&format!("Skill not written: {err}")),
                }
            } else {
                text.push_str("Skill not written: `skill.name` is required.");
            }
        }
        Ok(ToolOutput::new(text).with_metadata(data))
    }
}
