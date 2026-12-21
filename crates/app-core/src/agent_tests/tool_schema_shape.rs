//! The eager tool schemas with their prose removed.
//!
//! A tool description may be shortened to save request bytes; what the model
//! is allowed to send may not change with it. Each eager catalog entry is
//! pinned here without its `description` strings, so an edit that touches a
//! name, a type, an enum, a default or a required list fails this test, and an
//! edit that only rewrites prose does not.

use serde_json::Value;

use super::tool_tiers::{ProfileEnv, agent_with_mcp_management_tool};
use crate::config::CORE_TOOL_PROFILE;

/// One line per eager tool, in catalog order: the entry `build_tools` sends,
/// minus every `description` string.
const PINNED_SHAPES: &[&str] = &[
    r#"{"name":"agentgrep","parameters":{"properties":{"accept_large_output":{"type":"boolean"},"after":{"type":"integer"},"before":{"type":"integer"},"file":{"type":"string"},"glob":{"type":"string"},"intent":{"type":"string"},"max_files":{"type":"integer"},"max_regions":{"type":"integer"},"mode":{"enum":["grep","find","outline","trace","locate"],"type":"string"},"path":{"type":"string"},"paths_only":{"type":"boolean"},"query":{"type":"string"},"regex":{"type":"boolean"},"terms":{"items":{"type":"string"},"type":"array"},"type":{"type":"string"}},"required":["intent"],"type":"object"},"strict":false,"type":"function"}"#,
    r#"{"name":"apply_patch","parameters":{"properties":{"accept_large_output":{"type":"boolean"},"intent":{"type":"string"},"patch_text":{"type":"string"}},"required":["patch_text","intent"],"type":"object"},"strict":false,"type":"function"}"#,
    r#"{"name":"bash","parameters":{"properties":{"accept_large_output":{"type":"boolean"},"command":{"type":"string"},"cwd":{"type":"string"},"intent":{"type":"string"},"justification":{"type":"string"},"name":{"type":"string"},"notify":{"type":"boolean"},"notify_pattern":{"type":"string"},"pty":{"enum":["off","auto","always"],"type":"string"},"ready":{"properties":{"host":{"type":"string"},"log":{"type":"string"},"port":{"type":"integer"},"timeout_secs":{"type":"number"}},"type":"object"},"run_in_background":{"type":"boolean"},"stall_wake_seconds":{"type":"integer"},"timeout":{"type":"integer"},"wake":{"type":"boolean"}},"required":["command","intent"],"type":"object"},"strict":false,"type":"function"}"#,
    r#"{"name":"edit","parameters":{"properties":{"accept_large_output":{"type":"boolean"},"delete":{"type":"boolean"},"file_path":{"type":"string"},"intent":{"type":"string"},"move_to":{"type":"string"},"ops":{"items":{"properties":{"block":{"type":"boolean"},"end_anchor":{"type":"string"},"kind":{"enum":["replace","insert_before","insert_after","delete"],"type":"string"},"new_text":{"type":"string"},"start_anchor":{"type":"string"}},"required":["start_anchor"],"type":"object"},"minItems":1,"type":"array"}},"required":["file_path","intent"],"type":"object"},"strict":false,"type":"function"}"#,
    r#"{"name":"eval","parameters":{"additionalProperties":false,"properties":{"accept_large_output":{"type":"boolean"},"code":{"type":"string"},"fresh":{"default":false,"type":"boolean"},"intent":{"type":"string"},"reset":{"default":false,"type":"boolean"},"timeout":{"default":30,"maximum":3600,"minimum":1,"type":"integer"}},"required":["code","intent"],"type":"object"},"strict":false,"type":"function"}"#,
    r#"{"name":"ls","parameters":{"properties":{"accept_large_output":{"type":"boolean"},"ignore":{"items":{"type":"string"},"type":"array"},"intent":{"type":"string"},"path":{"type":"string"}},"required":["intent"],"type":"object"},"strict":false,"type":"function"}"#,
    r#"{"name":"read","parameters":{"properties":{"accept_large_output":{"type":"boolean"},"file_path":{"type":"string"},"full":{"type":"boolean"},"hashline":{"type":"boolean"},"intent":{"type":"string"},"limit":{"type":"integer"},"start_line":{"type":"integer"}},"required":["file_path","intent"],"type":"object"},"strict":false,"type":"function"}"#,
    r#"{"name":"task","parameters":{"properties":{"accept_large_output":{"type":"boolean"},"blocking":{"type":"boolean"},"context":{"type":"string"},"intent":{"type":"string"},"tasks":{"items":{"properties":{"agent":{"type":"string"},"name":{"type":"string"},"task":{"type":"string"},"tools":{"items":{"type":"string"},"type":"array"}},"required":["task"],"type":"object"},"type":"array"}},"required":["tasks","intent"],"type":"object"},"strict":false,"type":"function"}"#,
    r#"{"name":"todo","parameters":{"properties":{"accept_large_output":{"type":"boolean"},"goals":{"items":{"properties":{"autonomy":{"enum":["requested_only","necessary_followthrough","proactive","stewardship"],"type":"string"},"closed_feedback_loop":{"enum":["absent","weak","usable","strong","closed"],"type":"string"},"delivery_state":{"enum":["change_made","integrated","workflow_validated","outcome_delivered"],"type":"string"},"difficulty":{"enum":["trivial","routine","involved","complex","hard","expert","research","open_ended"],"type":"string"},"feedback_loop":{"type":"string"},"feedback_loop_coverage":{"enum":["narrow","main_paths","edge_and_integration_paths"],"type":"string"},"feedback_loop_relevance":{"enum":["indirect","synthetic","representative","acceptance_blocked","acceptance_aligned"],"type":"string"},"feedback_loop_traceability":{"enum":["unmapped","partial","complete"],"type":"string"},"group":{"type":"string"},"iteration_maturity":{"enum":["not_started","exploring","improving","plateau_unproven","outcome_reached","constraints_exhausted","plateau_confirmed","budget_exhausted"],"type":"string"},"stopping_evidence":{"type":"string"}},"required":["closed_feedback_loop","feedback_loop","feedback_loop_relevance","feedback_loop_coverage","feedback_loop_traceability"],"type":"object"},"type":"array"},"intent":{"type":"string"},"plan":{"properties":{"understands_user_intent":{"enum":["uncertain","partial","clear","complete"],"type":"string"},"user_intention":{"type":"string"}},"required":["user_intention","understands_user_intent"],"type":"object"},"todos":{"items":{"properties":{"blocker":{"maxLength":500,"type":"string"},"completion_confidence":{"enum":["speculative","plausible","validated","verified"],"type":"string"},"confidence":{"enum":["speculative","plausible","validated","verified"],"type":"string"},"content":{"type":"string"},"group":{"type":"string"},"id":{"type":"string"},"priority":{"type":"string"},"status":{"enum":["pending","in_progress","blocked","completed","cancelled"],"type":"string"}},"required":["content","status","priority","id","confidence"],"type":"object"},"type":"array"},"update":{"items":{"properties":{"id":{"type":"string"},"status":{"enum":["pending","in_progress","blocked","completed","cancelled"],"type":"string"}},"required":["id"],"type":"object"},"type":"array"}},"required":["intent"],"type":"object"},"strict":false,"type":"function"}"#,
    r#"{"name":"toolbox","parameters":{"properties":{"accept_large_output":{"type":"boolean"},"action":{"enum":["list","describe","run"],"type":"string"},"args":{"properties":{},"type":"object"},"intent":{"type":"string"},"tool":{"type":"string"}},"required":["action","intent"],"type":"object"},"strict":false,"type":"function"}"#,
    r#"{"name":"wait","parameters":{"properties":{"accept_large_output":{"type":"boolean"},"action":{"enum":["list","status","output","tail","cancel","cleanup","retention","watch","delivery","subscribe","wait"],"type":"string"},"children":{"type":"boolean"},"dry_run":{"type":"boolean"},"graceful_timeout_ms":{"type":"integer"},"include_output_preview":{"type":"boolean"},"intent":{"type":"string"},"latest":{"type":"boolean"},"lines":{"type":"integer"},"max_age_hours":{"type":"integer"},"max_wait_seconds":{"type":"integer"},"messages":{"type":"boolean"},"notify":{"type":"boolean"},"return_on_progress":{"type":"boolean"},"session_only":{"type":"boolean"},"stall_wake_seconds":{"type":"integer"},"status_filter":{"anyOf":[{"type":"string"},{"items":{"type":"string"},"type":"array"}]},"tail_lines":{"type":"integer"},"task_id":{"type":"string"},"task_ids":{"items":{"type":"string"},"type":"array"},"wait_mode":{"enum":["any","all","first_failure"],"type":"string"},"wake":{"type":"boolean"}},"required":["action","intent"],"type":"object"},"strict":false,"type":"function"}"#,
    r#"{"name":"web_search","parameters":{"properties":{"accept_large_output":{"type":"boolean"},"bing_market":{"type":"string"},"engine":{"enum":["duckduckgo","bing","searxng","custom"],"type":"string"},"intent":{"type":"string"},"num_results":{"type":"integer"},"query":{"type":"string"}},"required":["query","intent"],"type":"object"},"strict":false,"type":"function"}"#,
    r#"{"name":"webfetch","parameters":{"properties":{"accept_large_output":{"type":"boolean"},"format":{"enum":["text","markdown","html"],"type":"string"},"intent":{"type":"string"},"timeout":{"type":"integer"},"url":{"type":"string"}},"required":["url","intent"],"type":"object"},"strict":false,"type":"function"}"#,
    r#"{"name":"write","parameters":{"properties":{"accept_large_output":{"type":"boolean"},"content":{"type":"string"},"file_path":{"type":"string"},"intent":{"type":"string"}},"required":["file_path","content","intent"],"type":"object"},"strict":false,"type":"function"}"#,
];

/// Remove every `description` whose value is a string. A property that is
/// itself named `description` holds a schema object and stays.
fn strip_descriptions(value: &mut Value) {
    match value {
        Value::Object(map) => {
            if map.get("description").is_some_and(Value::is_string) {
                map.remove("description");
            }
            map.values_mut().for_each(strip_descriptions);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_descriptions),
        _ => {}
    }
}

/// The `core` profile's eager schemas keep their shape.
///
/// The observed lines are printed before they are compared, so a deliberate
/// schema change is re-pinned from the test's own output.
#[tokio::test]
async fn eager_tool_schema_shapes_are_pinned() {
    let _guard = crate::storage::lock_test_env();
    // `eval` is eager only where Python is on PATH; pinning it eager keeps the
    // catalog the same on every machine.
    let _env = ProfileEnv::new(
        CORE_TOOL_PROFILE,
        Some("[tools]\nprofile = \"core\"\n\n[tools.load_mode]\neval = \"essential\"\n"),
    );
    let agent = agent_with_mcp_management_tool().await;

    let definitions = agent.tool_definitions_for_debug().await;
    let shapes: Vec<String> = crate::provider::openai_request::build_tools(&definitions)
        .into_iter()
        .map(|mut tool| {
            strip_descriptions(&mut tool);
            tool.to_string()
        })
        .collect();
    for shape in &shapes {
        println!("TOOL_SCHEMA_SHAPE {shape}");
    }

    assert_eq!(shapes.len(), PINNED_SHAPES.len(), "the eager catalog changed size");
    for (shape, pinned) in shapes.iter().zip(PINNED_SHAPES) {
        assert_eq!(
            shape.as_str(),
            *pinned,
            "an eager tool schema changed outside its descriptions"
        );
    }
}
