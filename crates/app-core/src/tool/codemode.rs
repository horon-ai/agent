//! The `codemode` tool: run model-written JavaScript in an embedded QuickJS
//! sandbox that can call any tool available to the session.
//!
//! On by default on supported builds; disable with `[tools] codemode = false`. See
//! `horon-agent-codemode` for the sandbox itself. This module is the harness side:
//! it lists the session's tools, routes calls through [`Registry::execute`]
//! (so session policy, hooks, and MCP routing all apply), and persists the
//! script `store()` per session between runs.

use super::{Registry, Tool, ToolContext, ToolOutput, WeakRegistry};
use anyhow::Result;
use async_trait::async_trait;
use futures::future::BoxFuture;
use horon_agent_codemode::{Host, Limits, ToolInfo};
use horon_agent_tool_types::ToolVerdict;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Tools never reachable from inside a script: itself (no recursion) and
/// `batch` (pointless inside a script that already has `Promise.all`).
const EXCLUDED: &[&str] = &["codemode", "batch"];

/// Leave room for the result and summary even when a script logs heavily.
const MAX_REPORT_BYTES: usize = super::artifacts::GENERIC_CONDENSE_BUDGET_BYTES;
const MAX_CONSOLE_BYTES: usize = 8 * 1024;

const DESCRIPTION: &str = r#"Run a sandboxed JavaScript program that calls other tools. It can call any of your other tools, including MCP tools. Use it to chain, loop over, filter, or parallelize many tool calls in one step, so intermediate results never enter the conversation. Only what you `return` (plus console output) comes back.

The code is the body of an async function: use `await` and `return`.
- `await tools.<name>(args)` calls a tool with the same arguments it normally takes. JSON output is parsed into objects, other output is a string. Failures throw an Error.
- `await callTool(name, args)` does the same for names that are not valid identifiers.
- `listTools(filter?)` returns `[{name, description}]`. `describeTool(name)` returns the full description and input_schema. Call these first if unsure of a tool's arguments.
- `store(key, value)` / `load(key)` / `storedKeys()` keep JSON values across codemode calls in this session. Use them to avoid refetching.
- `console.log(...)` output is returned along with the result.
- Run independent calls in parallel with `Promise.all`.
No filesystem, network, timers, or modules exist except through tools. Limits: 64 MB heap, 300 s by default (set `timeout` to 1–300 seconds), 2000 tool calls per run.

Example:
const files = (await tools.bash({ command: "git ls-files '*.rs'" })).trim().split("\n");
const hits = await Promise.all(files.slice(0, 50).map(async (f) => {
  const text = await tools.read({ file_path: f, limit: 400 });
  return { f, todos: (text.match(/TODO/g) || []).length };
}));
store("todo_counts", hits);
return hits.filter((h) => h.todos > 0).sort((a, b) => b.todos - a.todos).slice(0, 10);"#;

pub struct CodemodeTool {
    registry: WeakRegistry,
}

impl CodemodeTool {
    pub(super) fn new(registry: WeakRegistry) -> Self {
        Self { registry }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodemodeInput {
    #[serde(alias = "script", alias = "source", alias = "js")]
    code: String,
    #[serde(default = "default_timeout")]
    timeout: u64,
    #[serde(default, rename = "intent")]
    _intent: Option<String>,
    #[serde(default, rename = "accept_large_output")]
    _accept_large_output: Option<bool>,
}

fn default_timeout() -> u64 {
    Limits::default().timeout.as_secs()
}

impl CodemodeInput {
    fn effective_timeout(&self) -> Result<Duration> {
        anyhow::ensure!(
            (1..=default_timeout()).contains(&self.timeout),
            "timeout must be 1–300 seconds"
        );
        Ok(Duration::from_secs(self.timeout))
    }
}

tokio::task_local! {
    static SCRIPT_CALL: ();
}

/// Whether a script made this call. Its output goes to the script, which may
/// drop it without the model ever seeing it.
pub(super) fn owns_subcall() -> bool {
    SCRIPT_CALL.try_with(|()| ()).is_ok()
}

struct RegistryHost {
    registry: Registry,
    ctx: ToolContext,
    counter: AtomicUsize,
}

impl Host for RegistryHost {
    fn call_tool(&self, name: String, args: Value) -> BoxFuture<'static, Result<Value, String>> {
        let n = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
        // A script's tool call EXECUTES a tool for the same session, so the
        // overflow guard inside `execute` must read that session's budget and
        // token count. A plain `clone()` installs a fresh `CompactionManager`
        // (the subagent default), which makes the guard compare the default
        // budget against the 18k overhead floor instead of the real one.
        let registry = self.registry.clone_sharing_compaction();
        let sub_ctx = self.ctx.for_subcall(format!("codemode-{n}-{name}"));
        Box::pin(async move {
            let args = match args {
                Value::Object(map) => Value::Object(map),
                other => return Err(format!("arguments must be an object, got {other}")),
            };
            match SCRIPT_CALL.scope((), registry.execute(&name, args, sub_ctx)).await {
                // "Failures throw an Error": a call the tool itself judged
                // failed, or a command that exited non-zero, is a failure the
                // script must see, not a string that reads like success.
                Ok(output) if call_failed(&output) => Err(output.output),
                Ok(output) => Ok(horon_agent_codemode::decode_tool_output(&output.output)),
                Err(err) => Err(crate::util::format_error_chain(&err)),
            }
        })
    }
}

/// Whether a tool call that returned output still failed.
fn call_failed(output: &ToolOutput) -> bool {
    output.verdict == Some(horon_agent_tool_types::ToolVerdict::Failed)
        || output
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.pointer("/exit_status/exit_code"))
            .and_then(Value::as_i64)
            .is_some_and(|code| code != 0)
}

/// Whether this build and config allow the codemode tool.
pub(crate) fn enabled() -> bool {
    horon_agent_codemode::AVAILABLE && crate::config::config().tools.codemode
}

fn store_path(session_id: &str) -> Option<PathBuf> {
    let safe: String = session_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if safe.is_empty() {
        return None;
    }
    Some(
        crate::storage::horon_agent_dir()
            .ok()?
            .join("codemode")
            .join(format!("{safe}.json")),
    )
}

fn load_store(session_id: &str) -> Map<String, Value> {
    store_path(session_id)
        .and_then(|path| crate::restricted_paths::read_regular_file(&path).ok())
        .and_then(|text| serde_json::from_str::<Map<String, Value>>(&text).ok())
        .unwrap_or_default()
}

fn save_store(session_id: &str, store: &Map<String, Value>) {
    let Some(path) = store_path(session_id) else {
        return;
    };
    if store.is_empty() {
        let _ = std::fs::remove_file(&path);
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if let Ok(bytes) = serde_json::to_vec(store)
        && std::fs::write(&tmp, bytes).is_ok()
    {
        let _ = std::fs::rename(&tmp, &path);
    }
}

fn append_with_limit(out: &mut String, text: &str, cap: usize, marker: &str) {
    if text.len() <= cap {
        out.push_str(text);
        return;
    }
    let cutoff = text.floor_char_boundary(cap.saturating_sub(marker.len()));
    out.push_str(&text[..cutoff]);
    out.push_str(marker);
}

pub(crate) fn render_report(out: &horon_agent_codemode::RunOutput) -> String {
    let mut footer = format!(
        "\n[{} tool call{}, {:.1}s",
        out.tool_calls,
        if out.tool_calls == 1 { "" } else { "s" },
        out.elapsed.as_secs_f64()
    );
    if !out.store.is_empty() {
        footer.push_str(", stored: ");
        for (index, key) in out.store.keys().take(20).enumerate() {
            if index > 0 {
                footer.push_str(", ");
            }
            append_with_limit(&mut footer, key, 64, "…");
        }
    }
    footer.push(']');

    let mut report = String::new();
    if !out.logs.is_empty() || out.logs_truncated {
        report.push_str("console:\n");
        const CONSOLE_CUT: &str = "...(console output truncated)\n";
        let mut remaining = MAX_CONSOLE_BYTES - CONSOLE_CUT.len();
        let mut truncated = out.logs_truncated;
        for line in &out.logs {
            if line.len() >= remaining {
                append_with_limit(&mut report, line, remaining, "");
                report.push('\n');
                truncated = true;
                break;
            }
            report.push_str(line);
            report.push('\n');
            remaining -= line.len() + 1;
        }
        if truncated {
            report.push_str(CONSOLE_CUT);
        }
        report.push('\n');
    }
    let (label, body) = match (&out.error, &out.result) {
        (Some(err), _) => ("error: ", std::borrow::Cow::Borrowed(err.as_str())),
        (None, Some(Value::String(text))) => ("result:\n", std::borrow::Cow::Borrowed(text.as_str())),
        (None, Some(value)) => (
            "result:\n",
            std::borrow::Cow::Owned(serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string())),
        ),
        (None, None) => ("result: ", std::borrow::Cow::Borrowed("undefined")),
    };
    report.push_str(label);
    let budget = MAX_REPORT_BYTES.saturating_sub(report.len() + footer.len() + 1);
    append_with_limit(
        &mut report,
        &body,
        budget,
        "\n...(truncated; return a smaller value or store() the rest)",
    );
    report.push('\n');
    report.push_str(&footer);
    report
}

#[async_trait]
impl Tool for CodemodeTool {
    fn name(&self) -> &str {
        "codemode"
    }

    fn description(&self) -> &str {
        DESCRIPTION
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["code"],
            "properties": {
                "intent": super::intent_schema_property(),
                "code": {
                    "type": "string",
                    "description": "Body of an async JavaScript function. Use await and return."
                },
                "timeout": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 300,
                    "default": 300,
                    "description": "Deadline in seconds for the whole run, including awaited tool calls."
                }
            }
        })
    }

    async fn execute(&self, input: Value, ctx: ToolContext) -> Result<ToolOutput> {
        let registry = self
            .registry
            .upgrade()
            .ok_or_else(|| anyhow::anyhow!("codemode registry is no longer available"))?;
        let params: CodemodeInput = serde_json::from_value(input)?;
        let timeout = params.effective_timeout()?;
        if params.code.trim().is_empty() {
            anyhow::bail!("code is empty");
        }

        let tools: Vec<ToolInfo> = registry
            .definitions_for_session(&ctx.session_id)
            .await
            .into_iter()
            .filter(|def| !EXCLUDED.contains(&def.name.as_str()))
            .map(|def| ToolInfo {
                name: def.name,
                description: def.description,
                input_schema: def.input_schema,
            })
            .collect();

        let host = Arc::new(RegistryHost {
            registry,
            ctx: ctx.clone(),
            counter: AtomicUsize::new(0),
        });
        let store = load_store(&ctx.session_id);
        let limits = Limits {
            timeout,
            ..Limits::default()
        };
        let cancelled = async {
            match ctx.graceful_shutdown_signal.as_ref() {
                Some(signal) => signal.notified().await,
                None => std::future::pending().await,
            }
        };
        let run_future = horon_agent_codemode::run(params.code, host, tools, store, limits);
        let out = tokio::select! {
            biased;
            _ = cancelled => {
                crate::logging::info(&format!(
                    "[tool:codemode] session={} cancelled via shutdown signal",
                    ctx.session_id
                ));
                return Ok(ToolOutput::new("codemode cancelled.\n")
                    .with_title("codemode: cancelled")
                    .with_verdict(ToolVerdict::Interrupted));
            }
            out = run_future => out,
        };
        if out.store_dirty {
            save_store(&ctx.session_id, &out.store);
        }

        crate::logging::info(&format!(
            "[tool:codemode] session={} calls={} elapsed_ms={} error={}",
            ctx.session_id,
            out.tool_calls,
            out.elapsed.as_millis(),
            out.error.as_deref().unwrap_or("none")
        ));

        let report = render_report(&out);
        if out.error.is_some() && out.tool_calls == 0 && out.logs.is_empty() {
            // Nothing happened: surface as a tool error without doubling the `Error:` / `error:` prefix.
            let body = report.strip_prefix("error: ").unwrap_or(&report);
            let body = body.strip_prefix("Error: ").unwrap_or(body);
            anyhow::bail!("{body}");
        }
        let output = ToolOutput::new(report).with_title(format!(
            "codemode: {} call{}",
            out.tool_calls,
            if out.tool_calls == 1 { "" } else { "s" }
        ));
        // Preserve logs and the call count, but do not advertise an uncaught
        // error as success after a script has already called another tool.
        if out.error.is_some() {
            Ok(output.with_verdict(ToolVerdict::Failed))
        } else {
            Ok(output)
        }
    }
}

#[cfg(test)]
#[path = "codemode_tests.rs"]
mod codemode_tests;
