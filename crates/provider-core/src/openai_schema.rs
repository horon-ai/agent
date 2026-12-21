use serde_json::Value;

/// Normalize a tool-parameter schema for the OpenAI function-parameters subset.
///
/// One construct OpenAI rejects fails the entire tool catalog rather than the
/// one tool, which is why this class of bug (#446, #495, #543, #687, #711, #713,
/// #754) has recurred: each fix appended a keyword to a deny-list, so the next
/// unlisted keyword from the next MCP server was the next outage.
///
/// The subset is now an allow-list in `horon-agent-schema-dialect`, shared with every
/// other provider, so a construct nobody has seen yet is dropped rather than
/// forwarded.
pub fn openai_compatible_schema(schema: &Value) -> Value {
    horon_agent_schema_dialect::normalize(schema, &horon_agent_schema_dialect::registry::OPENAI)
}

/// [`openai_compatible_schema`], also appending the name of every keyword or
/// string format the OpenAI dialect removed to `drops`.
///
/// A tool whose schema had to be narrowed is still sent, so the only record of
/// what the model never saw is this list.
pub fn openai_compatible_schema_reporting(schema: &Value, drops: &mut Vec<String>) -> Value {
    let mut log = horon_agent_schema_dialect::DropLog::enabled(drops);
    horon_agent_schema_dialect::normalize_reporting(schema, &horon_agent_schema_dialect::registry::OPENAI, &mut log)
}

/// Inline every local `$ref` (sibling keys win over the resolved target) and
/// merge a single-branch `allOf` into its parent.
///
/// An external, dangling or circular `$ref` is left as it is.
pub fn resolve_references(schema: &Value) -> Value {
    collapse_single_branch_allof(&inline_local_refs(schema))
}

/// Depth cap for `$ref` inlining. Deep chains are rare; a cap keeps a hostile
/// or accidentally recursive schema from expanding exponentially.
const MAX_REF_INLINE_DEPTH: usize = 32;

fn inline_local_refs(root: &Value) -> Value {
    let mut resolving: Vec<String> = Vec::new();
    inline_value(root, root, &mut resolving, 0)
}

fn inline_value(value: &Value, root: &Value, resolving: &mut Vec<String>, depth: usize) -> Value {
    let Value::Object(map) = value else {
        return match value {
            Value::Array(items) => Value::Array(
                items
                    .iter()
                    .map(|item| inline_value(item, root, resolving, depth + 1))
                    .collect(),
            ),
            other => other.clone(),
        };
    };
    if depth > MAX_REF_INLINE_DEPTH {
        return value.clone();
    }

    let mut merged = serde_json::Map::new();
    let mut unresolved = false;
    if let Some(Value::String(reference)) = map.get("$ref") {
        let inlineable = reference.starts_with("#/")
            && !resolving.iter().any(|seen| seen == reference)
            && depth < MAX_REF_INLINE_DEPTH;
        if inlineable {
            if let Some(target) = root
                .pointer(&reference[1..])
                .filter(|target| target.is_object())
                .cloned()
            {
                resolving.push(reference.clone());
                let resolved = inline_value(&target, root, resolving, depth + 1);
                resolving.pop();
                if let Value::Object(resolved_map) = resolved {
                    merged = resolved_map;
                } else {
                    unresolved = true;
                }
            } else {
                // Dangling or non-object target: keep the `$ref`.
                unresolved = true;
            }
        } else {
            unresolved = true;
        }
    }
    if unresolved {
        merged.insert("$ref".to_string(), map["$ref"].clone());
    }
    // Sibling keys win over the resolved target.
    for (key, child) in map {
        if key == "$ref" {
            continue;
        }
        merged.insert(key.clone(), inline_value(child, root, resolving, depth + 1));
    }
    Value::Object(merged)
}

fn collapse_single_branch_allof(value: &Value) -> Value {
    let Value::Object(map) = value else {
        return match value {
            Value::Array(items) => Value::Array(items.iter().map(collapse_single_branch_allof).collect()),
            other => other.clone(),
        };
    };

    let single_branch = map.get("allOf").and_then(|value| match value {
        Value::Array(items) if items.len() == 1 => items[0].as_object(),
        _ => None,
    });

    let mut out = serde_json::Map::new();
    for (key, child) in map {
        if key == "allOf" && single_branch.is_some() {
            continue;
        }
        out.insert(key.clone(), collapse_single_branch_allof(child));
    }
    if let Some(branch) = single_branch {
        for (key, child) in branch {
            merge_allof_branch(&mut out, key, collapse_single_branch_allof(child));
        }
    }
    Value::Object(out)
}

/// Fold one `allOf` branch into its parent. Both halves of an `allOf` apply, so
/// a collapsed object keeps the union of its declared properties and required
/// names; the parent's own entries win where the two disagree.
fn merge_allof_branch(out: &mut serde_json::Map<String, Value>, key: &str, collapsed: Value) {
    match key {
        "properties" => match (out.get_mut("properties"), collapsed) {
            (Some(Value::Object(existing)), Value::Object(extra)) => {
                for (name, schema) in extra {
                    existing.entry(name).or_insert(schema);
                }
            }
            (None, Value::Object(extra)) => {
                out.insert("properties".to_string(), Value::Object(extra));
            }
            _ => {}
        },
        "required" => match (out.get_mut("required"), collapsed) {
            (Some(Value::Array(existing)), Value::Array(extra)) => {
                for name in extra {
                    if !existing.contains(&name) {
                        existing.push(name);
                    }
                }
            }
            (None, Value::Array(extra)) => {
                out.insert("required".to_string(), Value::Array(extra));
            }
            _ => {}
        },
        _ => {
            out.entry(key.to_string()).or_insert(collapsed);
        }
    }
}
