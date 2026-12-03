use horon_agent_message_types::degradation::{DegradationKind, DegradationReceipt};
use horon_agent_message_types::{
    ContentBlock, Message as ChatMessage, Role, TOOL_OUTPUT_MISSING_TEXT, ToolDefinition, sanitize_tool_id,
};
use horon_agent_provider_core::openai_schema::{
    openai_compatible_schema, openai_compatible_schema_reporting, prepare_strict_schema, schema_supports_strict,
    strict_normalize_schema,
};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet, hash_map::Entry};
use std::sync::atomic::{AtomicU64, Ordering};

static REWRITTEN_ORPHAN_TOOL_OUTPUTS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenAiRequestLogLevel {
    Info,
    Warn,
}

/// OpenAI rejects `input[*].encrypted_content` strings above this size.
pub const OPENAI_ENCRYPTED_CONTENT_PROVIDER_MAX_CHARS: usize = 10_485_760;

/// Stay below the provider hard limit so JSON escaping/near-boundary changes do
/// not brick a session on the next replay.
pub const OPENAI_ENCRYPTED_CONTENT_SAFE_MAX_CHARS: usize = 9_500_000;

pub fn openai_encrypted_content_is_sendable(encrypted_content: &str) -> bool {
    encrypted_content.len() <= OPENAI_ENCRYPTED_CONTENT_SAFE_MAX_CHARS
}

pub fn openai_encrypted_content_fallback_summary(encrypted_content_len: usize) -> String {
    format!(
        "OpenAI native compaction state was discarded because its encrypted payload was {} chars, above HoronAgent's safe replay limit of {} chars (provider hard limit: {} chars). Earlier compacted details may be unavailable; use the recent visible messages and session search/tools if exact prior details are needed.",
        encrypted_content_len, OPENAI_ENCRYPTED_CONTENT_SAFE_MAX_CHARS, OPENAI_ENCRYPTED_CONTENT_PROVIDER_MAX_CHARS,
    )
}

pub fn is_openai_encrypted_content_too_large_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("encrypted_content")
        && (lower.contains("string_above_max_length")
            || lower.contains("string too long")
            || lower.contains("maximum length")
            || lower.contains("large_string_param")
            || lower.contains("largestringparam"))
}

pub fn build_tools(tools: &[ToolDefinition]) -> Vec<Value> {
    build_tools_reporting(tools, None)
}

/// [`build_tools`], also reporting what each schema lost to the dialect.
pub fn build_tools_reporting(tools: &[ToolDefinition], mut sink: Option<&mut Vec<DegradationReceipt>>) -> Vec<Value> {
    let mut built = Vec::with_capacity(tools.len());
    for tool in tools.iter().filter(|t| !t.defer_loading) {
        built.push(build_tool_reporting(tool, sink.as_deref_mut()));
    }
    built
}

/// Build the Responses API function definition for one tool.
pub fn build_tool(t: &ToolDefinition) -> Value {
    build_tool_reporting(t, None)
}

/// [`build_tool`], also reporting a dropped schema keyword, a disabled string
/// format and a lost strict-mode guarantee.
pub fn build_tool_reporting(t: &ToolDefinition, sink: Option<&mut Vec<DegradationReceipt>>) -> Value {
    // Only a reporting caller pays for the collector: with no sink the dialect
    // takes its disabled logging path and this stays empty without allocating.
    let mut dropped: Vec<String> = Vec::new();
    let compatible_schema = if sink.is_some() {
        openai_compatible_schema_reporting(&t.input_schema, &mut dropped)
    } else {
        openai_compatible_schema(&t.input_schema)
    };
    // Inline `$ref`s, collapse single-branch `allOf` and expand union types
    // first: each is expressible in the strict subset, so giving up on strict
    // mode for them would cost the structured-output guarantee for nothing.
    let mut strict_schema = prepare_strict_schema(&compatible_schema);
    let flattened = flatten_parameter_alternatives(&mut strict_schema);
    let supports_strict = !flattened && schema_supports_strict(&strict_schema);
    let parameters = if flattened {
        if sink.is_some() {
            let keyword = if t.input_schema.get("oneOf").is_some() && t.input_schema.get("anyOf").is_none() {
                "oneOf"
            } else {
                "anyOf"
            };
            dropped.push(keyword.to_string());
        }
        strict_schema
    } else if supports_strict {
        strict_normalize_schema(&strict_schema)
    } else {
        compatible_schema
    };
    if let Some(receipts) = sink {
        for target in dropped {
            receipts.push(DegradationReceipt::new(
                DegradationKind::SchemaKeywordDropped,
                t.name.clone(),
                target,
            ));
        }
        if !supports_strict {
            // The tool is still offered; only the structured-output guarantee
            // the strict subset provides is gone.
            receipts.push(DegradationReceipt::new(
                DegradationKind::StrictDisabled,
                t.name.clone(),
                "strict",
            ));
        }
    }
    serde_json::json!({
        "type": "function",
        "name": t.name,
        // Prompt-visible. Approximate token cost for this field:
        // t.description_token_estimate().
        "description": t.description,
        "strict": supports_strict,
        "parameters": parameters,
    })
}

/// OpenAI accepts alternatives inside properties. The function parameters
/// themselves must be an object. Keep the shared requirements and advertise
/// each branch's properties while the tool enforces the original schema.
fn flatten_parameter_alternatives(schema: &mut Value) -> bool {
    let Some(root) = schema.as_object_mut() else {
        return false;
    };
    // The dialect has already normalized oneOf and merged allOf.
    let Some(alternatives) = root.remove("anyOf") else {
        return false;
    };
    let mut properties = match root.remove("properties") {
        Some(Value::Object(properties)) => properties,
        _ => Map::new(),
    };
    let mut required = match root.remove("required") {
        Some(Value::Array(required)) => required,
        _ => Vec::new(),
    };
    if let Value::Array(branches) = alternatives {
        let mut branch_properties = BTreeMap::<String, Vec<Value>>::new();
        let mut common_required: Option<Vec<Value>> = None;
        for mut branch in branches {
            if branch["type"].as_str().is_some_and(|kind| kind != "object") || branch == Value::Bool(false) {
                continue;
            }
            flatten_parameter_alternatives(&mut branch);
            let Value::Object(mut branch) = branch else {
                common_required = Some(Vec::new());
                continue;
            };
            let names = match branch.remove("required") {
                Some(Value::Array(names)) => names,
                _ => Vec::new(),
            };
            match &mut common_required {
                Some(common) => common.retain(|name| names.contains(name)),
                None => common_required = Some(names),
            }
            if let Some(Value::Object(fields)) = branch.remove("properties") {
                for (name, field) in fields {
                    if !properties.contains_key(&name) {
                        let variants = branch_properties.entry(name).or_default();
                        if !variants.contains(&field) {
                            variants.push(field);
                        }
                    }
                }
            }
        }
        if let Some(common_required) = common_required {
            for name in common_required {
                if name.is_string() && !required.contains(&name) {
                    required.push(name);
                }
            }
        }
        for (name, mut variants) in branch_properties {
            let Some(last) = variants.pop() else { continue };
            let field = if variants.is_empty() {
                last
            } else {
                variants.push(last);
                serde_json::json!({"anyOf": variants})
            };
            properties.insert(name, field);
        }
    }
    root.insert("type".into(), Value::String("object".into()));
    root.insert("properties".into(), Value::Object(properties));
    if !required.is_empty() {
        root.insert("required".into(), Value::Array(required));
    }
    true
}

/// Insert Responses `additional_tools` items for `ContentBlock::ToolReference`
/// blocks.
///
/// Deferred definitions are omitted from the top-level `tools` array (which
/// is part of the cached prefix). Each referenced deferred tool is instead
/// loaded at the point in the conversation where it was referenced, right
/// after the matching `function_call_output`, so earlier input items and the
/// cached prefix are unchanged. References to tools not in `tools` (for
/// example a server that has since disconnected) are dropped.
pub fn insert_additional_tools(input: &mut Vec<Value>, messages: &[ChatMessage], tools: &[ToolDefinition]) {
    let deferred: HashMap<&str, &ToolDefinition> = tools
        .iter()
        .filter(|t| t.defer_loading)
        .map(|t| (t.name.as_str(), t))
        .collect();
    if deferred.is_empty() {
        return;
    }
    let mut by_call: Vec<(String, Vec<&ToolDefinition>)> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for msg in messages {
        for block in &msg.content {
            let ContentBlock::ToolReference { tool_use_id, tool_name } = block else {
                continue;
            };
            let Some(def) = deferred.get(tool_name.as_str()) else {
                continue;
            };
            if !seen.insert(def.name.as_str()) {
                continue;
            }
            let call_id = sanitize_tool_id(tool_use_id);
            match by_call.iter_mut().find(|(id, _)| *id == call_id) {
                Some((_, defs)) => defs.push(def),
                None => by_call.push((call_id, vec![def])),
            }
        }
    }
    for (call_id, defs) in by_call {
        let Some(pos) = input.iter().position(|item| {
            item.get("type").and_then(|v| v.as_str()) == Some("function_call_output")
                && item.get("call_id").and_then(|v| v.as_str()) == Some(call_id.as_str())
        }) else {
            continue;
        };
        input.insert(
            pos + 1,
            serde_json::json!({
                "type": "additional_tools",
                "role": "developer",
                "tools": defs.into_iter().map(build_tool).collect::<Vec<_>>(),
            }),
        );
    }
}

fn orphan_tool_output_to_user_message(item: &Value, missing_output: &str) -> Option<Value> {
    let output_value = item.get("output")?;
    let output = if let Some(text) = output_value.as_str() {
        text.trim().to_string()
    } else {
        output_value.to_string()
    };
    if output.is_empty() || output == missing_output {
        return None;
    }

    let call_id = item.get("call_id").and_then(|v| v.as_str()).unwrap_or("unknown_call");

    Some(serde_json::json!({
        "type": "message",
        "role": "user",
        "content": [{
            "type": "input_text",
            "text": format!("[Recovered orphaned tool output: {}]\n{}", call_id, output)
        }]
    }))
}

pub fn build_responses_input(messages: &[ChatMessage]) -> Vec<Value> {
    build_responses_input_with_logger(messages, |_, _| {})
}

/// Replace stored hosted-search `web_search_call` items with their labelled
/// text summary. Used when the request does not declare the hosted
/// `web_search` tool (native search off, Codex model, custom gateway, Copilot,
/// compaction), so the request never carries hosted-tool history it does not
/// declare.
pub fn downgrade_web_search_calls(input: &mut [Value]) {
    use horon_agent_message_types::provider_native::{PROVIDER_NATIVE_OPENAI, provider_native_text_fallback};
    for item in input.iter_mut() {
        if item.get("type").and_then(Value::as_str) != Some("web_search_call") {
            continue;
        }
        let text = provider_native_text_fallback(PROVIDER_NATIVE_OPENAI, item, None)
            .unwrap_or_else(|| "[web_search] (earlier provider-side search)".to_string());
        *item = serde_json::json!({
            "type": "message",
            "role": "assistant",
            "content": [{ "type": "output_text", "text": text }]
        });
    }
}

pub fn build_responses_input_with_logger(
    messages: &[ChatMessage],
    mut logger: impl FnMut(OpenAiRequestLogLevel, &str),
) -> Vec<Value> {
    let missing_output = format!("[Error] {}", TOOL_OUTPUT_MISSING_TEXT);

    let mut tool_result_last_pos: HashMap<String, usize> = HashMap::new();
    for (idx, msg) in messages.iter().enumerate() {
        if let Role::User = msg.role {
            for block in &msg.content {
                if let ContentBlock::ToolResult { tool_use_id, .. } = block {
                    tool_result_last_pos.insert(tool_use_id.clone(), idx);
                }
            }
        }
    }

    let mut items = Vec::new();
    let mut open_calls: HashSet<String> = HashSet::new();
    let mut pending_outputs: HashMap<String, String> = HashMap::new();
    let mut used_outputs: HashSet<String> = HashSet::new();
    let mut skipped_results = 0usize;
    let mut delayed_results = 0usize;
    let mut injected_missing = 0usize;

    for (idx, msg) in messages.iter().enumerate() {
        match msg.role {
            Role::User => {
                let mut content_parts: Vec<serde_json::Value> = Vec::new();
                for block in &msg.content {
                    match block {
                        ContentBlock::Image { media_type, data } => {
                            content_parts.push(serde_json::json!({
                                "type": "input_image",
                                "image_url": format!("data:{};base64,{}", media_type, data)
                            }));
                        }
                        ContentBlock::Audio { format, data } => {
                            content_parts.push(serde_json::json!({
                                "type": "input_audio",
                                "input_audio": { "data": data, "format": format }
                            }));
                        }
                        ContentBlock::Text { text, .. } => {
                            content_parts.push(serde_json::json!({
                                "type": "input_text",
                                "text": text
                            }));
                        }
                        ContentBlock::OpenAICompaction {
                            encrypted_content,
                            window,
                        } => {
                            if !content_parts.is_empty() {
                                items.push(serde_json::json!({
                                    "type": "message",
                                    "role": "user",
                                    "content": std::mem::take(&mut content_parts)
                                }));
                            }
                            // The retained window is the canonical next context
                            // window. Replay every item in order: keeping only the
                            // compaction item would drop the messages, reasoning
                            // and tool items the server chose to retain.
                            if !window.is_empty() {
                                if openai_encrypted_content_is_sendable(encrypted_content) {
                                    items.extend(window.iter().cloned());
                                } else {
                                    logger(
                                        OpenAiRequestLogLevel::Warn,
                                        &format!(
                                            "[openai] Dropping oversized native compaction window before request build ({} chars > safe limit {} chars)",
                                            encrypted_content.len(),
                                            OPENAI_ENCRYPTED_CONTENT_SAFE_MAX_CHARS,
                                        ),
                                    );
                                    items.push(serde_json::json!({
                                        "type": "message",
                                        "role": "user",
                                        "content": [{
                                            "type": "input_text",
                                            "text": openai_encrypted_content_fallback_summary(encrypted_content.len()),
                                        }]
                                    }));
                                }
                            } else if openai_encrypted_content_is_sendable(encrypted_content) {
                                items.push(serde_json::json!({
                                    "type": "compaction",
                                    "encrypted_content": encrypted_content,
                                }));
                            } else {
                                logger(
                                    OpenAiRequestLogLevel::Warn,
                                    &format!(
                                        "[openai] Dropping oversized native compaction payload before request build ({} chars > safe limit {} chars)",
                                        encrypted_content.len(),
                                        OPENAI_ENCRYPTED_CONTENT_SAFE_MAX_CHARS,
                                    ),
                                );
                                items.push(serde_json::json!({
                                    "type": "message",
                                    "role": "user",
                                    "content": [{
                                        "type": "input_text",
                                        "text": openai_encrypted_content_fallback_summary(encrypted_content.len()),
                                    }]
                                }));
                            }
                        }
                        ContentBlock::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                            ..
                        } => {
                            if !content_parts.is_empty() {
                                items.push(serde_json::json!({
                                    "type": "message",
                                    "role": "user",
                                    "content": std::mem::take(&mut content_parts)
                                }));
                            }
                            if used_outputs.contains(tool_use_id.as_str()) {
                                skipped_results += 1;
                                continue;
                            }
                            let output = if is_error == &Some(true) {
                                format!("[Error] {}", content)
                            } else {
                                content.clone()
                            };
                            if open_calls.contains(tool_use_id.as_str()) {
                                items.push(serde_json::json!({
                                    "type": "function_call_output",
                                    "call_id": sanitize_tool_id(tool_use_id),
                                    "output": output
                                }));
                                open_calls.remove(tool_use_id.as_str());
                                used_outputs.insert(tool_use_id.clone());
                            } else if pending_outputs.contains_key(tool_use_id.as_str()) {
                                skipped_results += 1;
                            } else {
                                pending_outputs.insert(tool_use_id.clone(), output);
                                delayed_results += 1;
                            }
                        }
                        _ => {}
                    }
                }
                if !content_parts.is_empty() {
                    items.push(serde_json::json!({
                        "type": "message",
                        "role": "user",
                        "content": content_parts
                    }));
                }
            }
            Role::Assistant => {
                // Outputs this pass supplies itself (a result recorded before
                // its call, or the missing-output marker) wait until every
                // call of the turn is out, so one turn's calls stay one run.
                let mut turn_outputs: Vec<Value> = Vec::new();
                for block in &msg.content {
                    match block {
                        ContentBlock::ProviderNative { provider, item } => {
                            use horon_agent_message_types::provider_native;
                            let is_web_search_call = provider == provider_native::PROVIDER_NATIVE_OPENAI
                                && item.get("type").and_then(Value::as_str) == Some("web_search_call");
                            if is_web_search_call {
                                items.push(item.clone());
                            } else if let Some(text) =
                                provider_native::provider_native_text_fallback(provider, item, None)
                            {
                                items.push(serde_json::json!({
                                    "type": "message",
                                    "role": "assistant",
                                    "content": [{ "type": "output_text", "text": text }]
                                }));
                            }
                        }
                        ContentBlock::Text { text, .. } => {
                            items.push(serde_json::json!({
                                "type": "message",
                                "role": "assistant",
                                "content": [{ "type": "output_text", "text": text }]
                            }));
                        }
                        a2ui @ ContentBlock::A2ui { .. } => {
                            if let Some(summary) = a2ui.a2ui_model_summary() {
                                items.push(serde_json::json!({
                                    "type": "message",
                                    "role": "assistant",
                                    "content": [{ "type": "output_text", "text": summary }]
                                }));
                            }
                        }
                        ContentBlock::OpenAIReasoning {
                            id,
                            summary,
                            encrypted_content,
                            ..
                        } => {
                            let mut item = serde_json::json!({
                                "type": "reasoning",
                                "id": id,
                                "summary": summary
                                    .iter()
                                    .map(|text| serde_json::json!({
                                        "type": "summary_text",
                                        "text": text,
                                    }))
                                    .collect::<Vec<_>>(),
                            });
                            if let Some(encrypted_content) = encrypted_content {
                                item["encrypted_content"] = serde_json::json!(encrypted_content);
                            }
                            items.push(item);
                        }
                        ContentBlock::ToolUse { id, name, input, .. } => {
                            let arguments = if input.is_object() {
                                serde_json::to_string(&input).unwrap_or_default()
                            } else {
                                "{}".to_string()
                            };
                            items.push(serde_json::json!({
                                "type": "function_call",
                                "name": name,
                                "arguments": arguments,
                                "call_id": sanitize_tool_id(id)
                            }));

                            if let Some(output) = pending_outputs.remove(id.as_str()) {
                                turn_outputs.push(serde_json::json!({
                                    "type": "function_call_output",
                                    "call_id": sanitize_tool_id(id),
                                    "output": output
                                }));
                                used_outputs.insert(id.clone());
                            } else {
                                let has_future_output =
                                    tool_result_last_pos.get(id).map(|pos| *pos > idx).unwrap_or(false);
                                if has_future_output {
                                    open_calls.insert(id.clone());
                                } else {
                                    injected_missing += 1;
                                    turn_outputs.push(serde_json::json!({
                                        "type": "function_call_output",
                                        "call_id": sanitize_tool_id(id),
                                        "output": missing_output.clone()
                                    }));
                                    used_outputs.insert(id.clone());
                                }
                            }
                        }
                        _ => {}
                    }
                }
                items.extend(turn_outputs);
            }
        }
    }

    for call_id in open_calls {
        if used_outputs.contains(&call_id) {
            continue;
        }
        if let Some(output) = pending_outputs.remove(&call_id) {
            items.push(serde_json::json!({
                "type": "function_call_output",
                "call_id": sanitize_tool_id(&call_id),
                "output": output
            }));
        } else {
            injected_missing += 1;
            items.push(serde_json::json!({
                "type": "function_call_output",
                "call_id": sanitize_tool_id(&call_id),
                "output": missing_output.clone()
            }));
        }
    }

    if delayed_results > 0 {
        logger(
            OpenAiRequestLogLevel::Info,
            &format!(
                "[openai] Delayed {} tool output(s) to preserve call ordering",
                delayed_results
            ),
        );
    }

    let mut rewritten_pending_orphans = 0usize;
    if !pending_outputs.is_empty() {
        let mut pending_entries: Vec<(String, String)> = std::mem::take(&mut pending_outputs).into_iter().collect();
        pending_entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (call_id, output) in pending_entries {
            let orphan_item = serde_json::json!({
                "type": "function_call_output",
                "call_id": sanitize_tool_id(&call_id),
                "output": output,
            });
            if let Some(message_item) = orphan_tool_output_to_user_message(&orphan_item, &missing_output) {
                items.push(message_item);
                rewritten_pending_orphans += 1;
            } else {
                skipped_results += 1;
            }
        }
    }

    if injected_missing > 0 {
        logger(
            OpenAiRequestLogLevel::Info,
            &format!(
                "[openai] Injected {} synthetic tool output(s) to prevent API error",
                injected_missing
            ),
        );
    }
    if rewritten_pending_orphans > 0 {
        let total = REWRITTEN_ORPHAN_TOOL_OUTPUTS.fetch_add(rewritten_pending_orphans as u64, Ordering::Relaxed)
            + rewritten_pending_orphans as u64;
        logger(
            OpenAiRequestLogLevel::Info,
            &format!(
                "[openai] Rewrote {} pending orphaned tool output(s) as user messages (total={})",
                rewritten_pending_orphans, total
            ),
        );
    }
    if skipped_results > 0 {
        logger(
            OpenAiRequestLogLevel::Info,
            &format!(
                "[openai] Filtered {} orphaned tool result(s) to prevent API error",
                skipped_results
            ),
        );
    }

    enum StagedItem {
        Item(Value),
        Output(String),
    }
    fn field<'a>(item: &'a Value, key: &str) -> Option<&'a str> {
        item.get(key).and_then(Value::as_str)
    }
    let is_call_item = |item: &Value| matches!(field(item, "type"), Some("function_call" | "custom_tool_call"));
    let is_missing_output = |item: &Value| field(item, "output") == Some(missing_output.as_str());
    let missing_item = |call_id: &str| serde_json::json!({ "type": "function_call_output", "call_id": call_id, "output": missing_output });
    let mut output_ids: HashSet<String> = items
        .iter()
        .filter(|item| field(item, "type") == Some("function_call_output"))
        .filter_map(|item| field(item, "call_id").map(str::to_string))
        .collect();

    let mut output_map: HashMap<String, (usize, Value)> = HashMap::new();
    let mut call_counts: HashMap<String, usize> = HashMap::new();
    let mut staged: Vec<StagedItem> = Vec::with_capacity(items.len());
    let mut extra_injected = 0usize;
    for item in items {
        if field(&item, "type") == Some("function_call_output")
            && let Some(call_id) = field(&item, "call_id").map(str::to_string)
        {
            match output_map.entry(call_id.clone()) {
                Entry::Occupied(mut entry) if is_missing_output(&entry.get().1) && !is_missing_output(&item) => {
                    let (prev_idx, prev_item) = std::mem::replace(entry.get_mut(), (staged.len(), item));
                    staged[prev_idx] = StagedItem::Item(prev_item);
                    staged.push(StagedItem::Output(call_id));
                }
                Entry::Occupied(_) => staged.push(StagedItem::Item(item)),
                Entry::Vacant(entry) => {
                    entry.insert((staged.len(), item));
                    staged.push(StagedItem::Output(call_id));
                }
            }
            continue;
        }
        let call_id = is_call_item(&item)
            .then(|| field(&item, "call_id").map(str::to_string))
            .flatten();
        staged.push(StagedItem::Item(item));
        if let Some(call_id) = call_id {
            *call_counts.entry(call_id.clone()).or_insert(0) += 1;
            if output_ids.insert(call_id.clone()) {
                extra_injected += 1;
                output_map.insert(call_id.clone(), (staged.len(), missing_item(&call_id)));
                staged.push(StagedItem::Output(call_id));
            }
        }
    }

    if extra_injected > 0 {
        logger(
            OpenAiRequestLogLevel::Info,
            &format!("[openai] Safety-injected {extra_injected} missing tool output(s) at request build"),
        );
    }

    let mut ordered: Vec<Value> = Vec::with_capacity(staged.len());
    let mut used_outputs: HashSet<String> = HashSet::new();
    let (mut injected_ordered, mut dropped_duplicate_outputs, mut rewritten_orphans, mut skipped_empty_orphans) =
        (0usize, 0usize, 0usize, 0usize);

    // Calls the model made in one turn arrive as consecutive call items. They
    // stay consecutive here, with their outputs following the whole run in
    // call order: interleaving each output right after its call would read as
    // one call per turn, which a Chat Completions endpoint receives as several
    // assistant messages and a session-aware gateway as a rewritten history.
    let mut push_orphan = |item: Option<&Value>, ordered: &mut Vec<Value>| {
        if let Some(msg) = item.and_then(|v| orphan_tool_output_to_user_message(v, &missing_output)) {
            ordered.push(msg);
            rewritten_orphans += 1;
        } else {
            skipped_empty_orphans += 1;
        }
    };
    let mut staged = staged.into_iter().peekable();
    while let Some(entry) = staged.next() {
        let item = match entry {
            StagedItem::Output(call_id) => {
                if used_outputs.contains(&call_id) {
                    dropped_duplicate_outputs += 1;
                } else {
                    push_orphan(output_map.get(&call_id).map(|(_, v)| v), &mut ordered);
                }
                continue;
            }
            StagedItem::Item(item) => item,
        };
        if is_call_item(&item) {
            let run_start = ordered.len();
            ordered.push(item);
            while let Some(StagedItem::Item(next)) =
                staged.next_if(|s| matches!(s, StagedItem::Item(v) if is_call_item(v)))
            {
                ordered.push(next);
            }
            for index in run_start..ordered.len() {
                let Some(call_id) = field(&ordered[index], "call_id").map(str::to_string) else {
                    continue;
                };
                let output_item = match call_counts.get_mut(&call_id) {
                    Some(count) if *count > 1 => {
                        *count -= 1;
                        output_map.get(&call_id).map(|(_, v)| v.clone())
                    }
                    _ => output_map.remove(&call_id).map(|(_, v)| v),
                };
                if let Some(output_item) = output_item {
                    ordered.push(output_item);
                } else {
                    injected_ordered += 1;
                    ordered.push(missing_item(&call_id));
                }
                used_outputs.insert(call_id);
            }
            continue;
        }
        if field(&item, "type") == Some("function_call_output") {
            if field(&item, "call_id").is_some_and(|id| used_outputs.contains(id)) {
                dropped_duplicate_outputs += 1;
            } else {
                push_orphan(Some(&item), &mut ordered);
            }
            continue;
        }
        ordered.push(item);
    }

    if injected_ordered > 0 {
        logger(
            OpenAiRequestLogLevel::Info,
            &format!(
                "[openai] Inserted {} tool output(s) to enforce call ordering",
                injected_ordered
            ),
        );
    }
    if dropped_duplicate_outputs > 0 {
        logger(
            OpenAiRequestLogLevel::Info,
            &format!(
                "[openai] Dropped {} duplicate tool output(s) during re-ordering",
                dropped_duplicate_outputs
            ),
        );
    }
    if rewritten_orphans > 0 {
        let total = REWRITTEN_ORPHAN_TOOL_OUTPUTS.fetch_add(rewritten_orphans as u64, Ordering::Relaxed)
            + rewritten_orphans as u64;
        logger(
            OpenAiRequestLogLevel::Info,
            &format!(
                "[openai] Rewrote {} orphaned tool output(s) as user messages (total={})",
                rewritten_orphans, total
            ),
        );
    }
    if skipped_empty_orphans > 0 {
        logger(
            OpenAiRequestLogLevel::Info,
            &format!(
                "[openai] Skipped {} empty orphaned tool output(s) during re-ordering",
                skipped_empty_orphans
            ),
        );
    }

    ordered
}

#[cfg(test)]
mod tests {
    use super::*;
    use horon_agent_message_types::ToolDefinition;
    use serde_json::json;

    #[test]
    fn build_tools_flattens_allof_schema_for_openai() {
        let defs = vec![ToolDefinition {
            name: "read".to_string(),
            description: "Read params".to_string(),
            input_schema: json!({
                "allOf": [
                    {
                        "type": "object",
                        "properties": {
                            "file_path": { "type": "string" }
                        },
                        "required": ["file_path"]
                    },
                    {
                        "type": "object",
                        "properties": {
                            "start_line": { "type": "integer" }
                        }
                    }
                ]
            }),
            defer_loading: false,
        }];

        let api_tools = build_tools(&defs);
        let parameters = &api_tools[0]["parameters"];

        assert!(parameters.get("allOf").is_none());
        assert_eq!(parameters["type"], json!("object"));
        assert_eq!(parameters["properties"]["file_path"]["type"], json!("string"));
        assert_eq!(
            parameters["properties"]["start_line"]["type"],
            json!(["integer", "null"])
        );
    }

    #[test]
    fn build_tool_inlines_local_refs_and_moves_unsupported_constraints_into_the_description() {
        let definition = ToolDefinition {
            name: "lookup".to_string(),
            description: "Look something up".to_string(),
            input_schema: json!({
                "type": "object",
                "$defs": { "name": { "type": "string", "minLength": 1 } },
                "properties": { "name": { "$ref": "#/$defs/name" } },
                "required": ["name"]
            }),
            defer_loading: false,
        };

        let tool = build_tool(&definition);
        assert_eq!(tool["strict"], json!(true), "{tool}");
        let parameters = &tool["parameters"];
        assert!(parameters["properties"]["name"].get("$ref").is_none(), "{parameters}");
        assert!(
            parameters["properties"]["name"].get("minLength").is_none(),
            "{parameters}"
        );
        assert!(
            parameters["properties"]["name"]["description"]
                .as_str()
                .is_some_and(|description| description.contains("(minLength: 1)")),
            "the constraint must survive as prose: {parameters}"
        );
        // The inlined shape is still required, so strict mode keeps its promise.
        assert_eq!(parameters["required"], json!(["name"]));
    }

    #[test]
    fn build_tool_keeps_a_dangling_ref_non_strict() {
        let definition = ToolDefinition {
            name: "lookup".to_string(),
            description: "Look something up".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": { "name": { "$ref": "#/$defs/missing" } },
                "required": ["name"]
            }),
            defer_loading: false,
        };

        let tool = build_tool(&definition);
        assert_eq!(tool["strict"], json!(false), "{tool}");
        assert_eq!(
            tool["parameters"]["properties"]["name"]["$ref"],
            json!("#/$defs/missing")
        );
    }

    #[test]
    fn build_responses_input_logs_oversized_native_compaction() {
        let oversized = "x".repeat(OPENAI_ENCRYPTED_CONTENT_SAFE_MAX_CHARS + 1);
        let messages = vec![ChatMessage {
            role: Role::User,
            content: vec![ContentBlock::OpenAICompaction {
                encrypted_content: oversized,
                window: Vec::new(),
            }],
            timestamp: None,
            tool_duration_ms: None,
        }];
        let mut logs = Vec::new();

        let items = build_responses_input_with_logger(&messages, |level, message| {
            logs.push((level, message.to_string()));
        });

        assert!(items.iter().any(|item| {
            item.get("type").and_then(|v| v.as_str()) == Some("message")
                && item.get("role").and_then(|v| v.as_str()) == Some("user")
        }));
        assert!(logs.iter().any(|(level, message)| {
            *level == OpenAiRequestLogLevel::Warn && message.contains("Dropping oversized native compaction payload")
        }));
    }

    #[test]
    fn build_responses_input_replays_openai_reasoning_without_output_only_status() {
        let messages = vec![ChatMessage {
            role: Role::Assistant,
            content: vec![ContentBlock::OpenAIReasoning {
                id: "rs_123".to_string(),
                summary: vec!["Checked constraints.".to_string()],
                encrypted_content: Some("enc_reasoning".to_string()),
                status: Some("completed".to_string()),
            }],
            timestamp: None,
            tool_duration_ms: None,
        }];

        let items = build_responses_input(&messages);

        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["type"], json!("reasoning"));
        assert_eq!(items[0]["id"], json!("rs_123"));
        assert_eq!(items[0]["encrypted_content"], json!("enc_reasoning"));
        assert!(items[0].get("status").is_none());
        assert_eq!(
            items[0]["summary"],
            json!([{ "type": "summary_text", "text": "Checked constraints." }])
        );
    }

    #[test]
    fn build_responses_input_replays_web_search_calls_and_downgrades_foreign_items() {
        let web_search_call = json!({
            "type": "web_search_call", "id": "ws_1", "status": "completed",
            "action": {"type": "search", "query": "horon-agent"}
        });
        let messages = vec![ChatMessage {
            role: Role::Assistant,
            content: vec![
                ContentBlock::ProviderNative {
                    provider: "openai".to_string(),
                    item: web_search_call.clone(),
                },
                ContentBlock::ProviderNative {
                    provider: "anthropic".to_string(),
                    item: json!({"type": "web_search_tool_result", "tool_use_id": "s", "content": [
                        {"type": "web_search_result", "url": "https://a.example", "title": "A", "encrypted_content": "ENC"}
                    ]}),
                },
            ],
            timestamp: None,
            tool_duration_ms: None,
        }];

        let items = build_responses_input(&messages);

        assert_eq!(items.len(), 2);
        assert_eq!(items[0], web_search_call);
        assert_eq!(items[1]["type"], json!("message"));
        let text = items[1]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("https://a.example"), "{text}");
        assert!(!text.contains("ENC"));
    }

    /// Integration-level regression test for issue #687: the payload actually
    /// sent to OpenAI must not carry `uniqueItems`.
    ///
    /// The schema-level tests in `horon-agent-provider-core` cover normalization, but
    /// the bug was that this whole request got rejected, so the guarantee is
    /// worth asserting on the real tool payload, including after the strict
    /// pass runs on top.
    #[test]
    fn build_tools_strips_unique_items_from_the_request_payload() {
        // The reporter's MCP schema (@tubealfred/mcp youtube_*_batch).
        let defs = vec![ToolDefinition {
            name: "mcp__tubealfred__youtube_channels_batch".to_string(),
            description: "Batch fetch channels".to_string(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "maxItems": 50,
                        "uniqueItems": true
                    },
                    "fields": { "type": ["string", "null"] }
                },
                "required": ["ids"]
            }),
            defer_loading: false,
        }];

        let api_tools = build_tools(&defs);
        let payload = serde_json::to_string(&api_tools).expect("serialize tools");
        assert!(
            !payload.contains("\"uniqueItems\""),
            "the serialized request must not carry a keyword OpenAI rejects: {payload}"
        );

        // The tool is still usable: the parameter survives and the constraints
        // strict mode cannot carry are recorded in its description instead of
        // vanishing, so the model still knows about them.
        let parameters = &api_tools[0]["parameters"];
        assert_eq!(parameters["properties"]["ids"]["type"], json!("array"));
        assert_eq!(parameters["properties"]["ids"]["items"]["type"], json!("string"));
        assert!(parameters["properties"]["ids"].get("minItems").is_none());
        assert!(parameters["properties"]["ids"].get("maxItems").is_none());
        let description = parameters["properties"]["ids"]["description"]
            .as_str()
            .expect("the dropped constraints are kept as a description");
        assert!(description.contains("(minItems: 1)"), "{description}");
        assert!(description.contains("(maxItems: 50)"), "{description}");
        assert!(
            parameters["required"]
                .as_array()
                .expect("required array")
                .contains(&json!("ids")),
            "ids must stay required"
        );
    }

    fn deferred_def(name: &str) -> ToolDefinition {
        ToolDefinition::new(name, "d", json!({"type":"object","properties":{}})).deferred()
    }

    fn msg(role: Role, content: Vec<ContentBlock>) -> ChatMessage {
        ChatMessage {
            role,
            content,
            timestamp: None,
            tool_duration_ms: None,
        }
    }

    #[test]
    fn build_tools_omits_deferred_definitions() {
        let defs = vec![
            ToolDefinition::new("bash", "b", json!({"type":"object","properties":{}})),
            deferred_def("mcp__weather__forecast"),
        ];
        let tools = build_tools(&defs);
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], json!("bash"));
    }

    #[test]
    fn tool_reference_inserts_additional_tools_after_its_output() {
        let messages = vec![
            msg(
                Role::Assistant,
                vec![ContentBlock::ToolUse {
                    id: "call_1".into(),
                    name: "mcp_search".into(),
                    input: json!({"query": "weather"}),
                    thought_signature: None,
                }],
            ),
            msg(
                Role::User,
                vec![
                    ContentBlock::ToolResult {
                        tool_use_id: "call_1".into(),
                        content: "found".into(),
                        is_error: None,
                        verdict: None,
                    },
                    ContentBlock::ToolReference {
                        tool_use_id: "call_1".into(),
                        tool_name: "mcp__weather__forecast".into(),
                    },
                    ContentBlock::ToolReference {
                        tool_use_id: "call_1".into(),
                        tool_name: "mcp__gone__tool".into(),
                    },
                ],
            ),
            msg(
                Role::User,
                vec![ContentBlock::Text {
                    text: "go".into(),
                    cache_control: None,
                }],
            ),
        ];
        let tools = vec![ToolDefinition::new(
            "mcp__weather__forecast",
            "Find the forecast by date or offset",
            json!({"anyOf": [
                {"type": "object", "properties": {"city": {"type": "string"}, "date": {"type": "string"}}, "required": ["city", "date"]},
                {"type": "object", "properties": {"city": {"type": "string"}, "offset": {"type": "integer"}}, "required": ["city", "offset"]}
            ]}),
        ).deferred()];
        let mut input = build_responses_input(&messages);
        let before = input.clone();
        insert_additional_tools(&mut input, &messages, &tools);

        assert_eq!(input.len(), before.len() + 1);
        let pos = input
            .iter()
            .position(|item| item["type"] == json!("additional_tools"))
            .expect("additional_tools item");
        assert_eq!(input[pos - 1]["type"], json!("function_call_output"));
        assert_eq!(input[pos]["role"], json!("developer"));
        let loaded: Vec<&str> = input[pos]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(loaded, vec!["mcp__weather__forecast"]);
        let definition = &input[pos]["tools"][0];
        assert_eq!(definition["strict"], false);
        assert_eq!(
            definition["parameters"],
            json!({
                "type": "object", "required": ["city"],
                "properties": {"city": {"type": "string"}, "date": {"type": "string"}, "offset": {"type": "integer"}}
            })
        );
        // Everything before the insertion point is unchanged (cache prefix).
        assert_eq!(&input[..pos], &before[..pos]);
    }

    #[test]
    fn tool_reference_without_deferred_definition_is_ignored() {
        let messages = vec![msg(
            Role::User,
            vec![ContentBlock::ToolReference {
                tool_use_id: "call_1".into(),
                tool_name: "mcp__weather__forecast".into(),
            }],
        )];
        let mut input = build_responses_input(&messages);
        let before = input.clone();
        insert_additional_tools(&mut input, &messages, &[]);
        assert_eq!(input, before);
    }
}
