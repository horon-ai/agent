use serde_json::Value;
use std::collections::HashSet;

/// Normalize a tool-parameter schema for the OpenAI function-parameters subset.
///
/// One construct OpenAI rejects fails the entire tool catalog rather than the
/// one tool, which is why this class of bug (#446, #495, #543, #687, #711, #713,
/// #754) has recurred: each fix appended a keyword to a deny-list, so the next
/// unlisted keyword from the next MCP server was the next outage.
///
/// The subset is now an allow-list in `horon-agent-schema-dialect`, shared with every
/// other provider, so a construct nobody has seen yet is dropped rather than
/// forwarded. Strict-mode eligibility and normalization stay here: they are
/// OpenAI-specific and have no dialect equivalent.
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

/// Resolve the schema into the shape OpenAI's strict subset can express,
/// before eligibility is judged.
///
/// Three legal JSON Schema constructs are rewritten rather than abandoned,
/// because each one *can* be said in the strict subset:
///
/// * local `$ref`s are inlined (sibling keys win over the resolved target);
/// * a single-branch `allOf` is merged into its parent;
/// * `type: ["string", "null"]` becomes an `anyOf` whose branches each name
///   one type.
///
/// Anything that cannot be resolved — an external `$ref`, a cycle — is left
/// untouched, which makes the eligibility check fail closed and keeps the tool
/// usable without `strict`.
pub fn prepare_strict_schema(schema: &Value) -> Value {
    let inlined = inline_local_refs(schema);
    let collapsed = collapse_single_branch_allof(&inlined);
    expand_union_types(&collapsed)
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
                // Dangling or non-object target: keep the `$ref` so strict
                // eligibility fails closed.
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

fn expand_union_types(value: &Value) -> Value {
    let Value::Object(map) = value else {
        return match value {
            Value::Array(items) => Value::Array(items.iter().map(expand_union_types).collect()),
            other => other.clone(),
        };
    };

    let mut out = serde_json::Map::new();
    for (key, child) in map {
        let expanded = match key.as_str() {
            "properties" | "$defs" | "definitions" | "patternProperties" => match child {
                Value::Object(children) => Value::Object(
                    children
                        .iter()
                        .map(|(child_key, child_value)| (child_key.clone(), expand_union_types(child_value)))
                        .collect(),
                ),
                _ => expand_union_types(child),
            },
            _ => expand_union_types(child),
        };
        out.insert(key.clone(), expanded);
    }

    let Some(Value::Array(types)) = out.get("type").cloned() else {
        return Value::Object(out);
    };
    let names: Vec<String> = types
        .iter()
        .filter_map(|value| value.as_str().map(str::to_string))
        .collect();
    if names.is_empty() {
        return Value::Object(out);
    }
    if names.len() == 1 {
        out.insert("type".to_string(), Value::String(names[0].clone()));
        return Value::Object(out);
    }

    // Strict mode wants one type per schema object, so a union type becomes a
    // union of schemas. Type-specific keywords stay only on the branch that can
    // use them: a `properties` map on the string branch is meaningless and
    // makes the strict validator reject the catalog.
    let description = out.remove("description");
    let mut variants = Vec::with_capacity(names.len());
    for name in names {
        let mut variant = out.clone();
        variant.insert("type".to_string(), Value::String(name.clone()));
        if name != "object" {
            variant.remove("properties");
            variant.remove("required");
            variant.remove("additionalProperties");
        }
        if name != "array" {
            variant.remove("items");
            variant.remove("prefixItems");
        }
        variants.push(Value::Object(variant));
    }
    let mut wrapper = serde_json::Map::new();
    wrapper.insert("anyOf".to_string(), Value::Array(variants));
    if let Some(description) = description {
        wrapper.insert("description".to_string(), description);
    }
    Value::Object(wrapper)
}

/// Whether a schema declares enough type information for OpenAI strict mode.
/// An "empty" schema like `{"description": "..."}` accepts any instance in JSON
/// Schema, but OpenAI's strict subset requires a concrete type keyword.
fn schema_has_type_info(schema: &Value) -> bool {
    match schema {
        Value::Bool(_) => false,
        Value::Object(map) => [
            "type",
            "enum",
            "const",
            "$ref",
            "anyOf",
            "oneOf",
            "allOf",
            "properties",
            "items",
        ]
        .iter()
        .any(|key| map.contains_key(*key)),
        _ => true,
    }
}

pub fn schema_supports_strict(schema: &Value) -> bool {
    fn check_map(map: &serde_json::Map<String, Value>) -> bool {
        let is_object_typed = match map.get("type") {
            Some(Value::String(t)) => t == "object",
            Some(Value::Array(types)) => types.iter().any(|v| v.as_str() == Some("object")),
            _ => false,
        };
        let has_properties = map
            .get("properties")
            .and_then(|v| v.as_object())
            .map(|props| !props.is_empty())
            .unwrap_or(false);

        if is_object_typed && !has_properties {
            return false;
        }
        if is_object_typed {
            if matches!(map.get("additionalProperties"), Some(Value::Bool(true))) {
                return false;
            }
            if matches!(map.get("additionalProperties"), Some(Value::Object(_))) {
                return false;
            }
        }
        // A declared property that says nothing about its type is legal JSON
        // Schema (an empty schema accepts anything) and Anthropic takes it, but
        // OpenAI's strict validator rejects the whole catalog over it (#713:
        // cua-driver's `set_config.value`, whose type genuinely depends on
        // `key`). Strict eligibility must fail closed here: the schema is still
        // sent, just without `strict: true`, so the tool stays usable.
        if let Some(Value::Object(properties)) = map.get("properties")
            && properties.values().any(|property| !declares_a_type(property))
        {
            return false;
        }

        // The same rule inside a combiner. A branch that only adds a
        // constraint (`{"required": ["memory_id"]}`) or only an enum, with no
        // type of its own, cannot satisfy OpenAI's strict object requirements
        // and fails the whole catalog (#711, observed on a real MCP catalog).
        //
        // Branches are held to a stricter bar than properties: a bare `enum`
        // is enough to describe a property, but a combiner branch must name a
        // `type` (OpenAI reports "schema must have a 'type' key"), which is the
        // same rule the registry-wide sweep already enforces on horon-agent's own
        // tools.
        for combiner in ["anyOf", "oneOf", "allOf"] {
            if let Some(Value::Array(branches)) = map.get(combiner)
                && branches.iter().any(|branch| !branch_names_a_type(branch))
            {
                return false;
            }
        }

        // An array whose `items` are unconstrained: strict mode requires the
        // element shape to be known (#711).
        let is_array_typed = match map.get("type") {
            Some(Value::String(t)) => t == "array",
            Some(Value::Array(types)) => types.iter().any(|v| v.as_str() == Some("array")),
            _ => false,
        };
        if is_array_typed && !map.get("items").is_some_and(declares_a_type) {
            return false;
        }

        // A `$ref` that survived normalization points at a definition the
        // request does not carry (`$defs` is stripped for some paths), so the
        // strict validator cannot resolve it (#711).
        if map.contains_key("$ref") {
            return false;
        }

        // A property carrying no type information at all (e.g. only a
        // `description`) is valid JSON Schema, but strict normalization turns it
        // into an untyped `anyOf` branch that makes OpenAI reject the entire tool
        // catalog. Fall back to non-strict instead. See issue #713.
        if let Some(Value::Object(props)) = map.get("properties")
            && props.values().any(|prop| !schema_has_type_info(prop))
        {
            return false;
        }

        map.values().all(schema_supports_strict)
    }

    match schema {
        Value::Object(map) => check_map(map),
        Value::Array(items) => items.iter().all(schema_supports_strict),
        _ => true,
    }
}

/// Whether a subschema says anything about what it accepts.
///
/// `true` for a boolean schema: `true`/`false` are complete JSON Schemas whose
/// meaning is unambiguous, unlike an object that simply omits `type`.
fn declares_a_type(schema: &Value) -> bool {
    let Some(map) = schema.as_object() else {
        return schema.is_boolean();
    };
    const TYPE_BEARING_KEYWORDS: &[&str] = &[
        "type",
        "enum",
        "const",
        "anyOf",
        "oneOf",
        "allOf",
        "$ref",
        "properties",
        "items",
    ];
    TYPE_BEARING_KEYWORDS.iter().any(|keyword| map.contains_key(*keyword))
}

/// Whether a combiner branch names a concrete `type`.
///
/// Stricter than [`declares_a_type`]: OpenAI accepts a property described only
/// by an `enum`, but rejects a *branch* that does not name a `type`, which is
/// what #711's `mcp__cirqul__create_object` hit with an enum-only `anyOf`
/// branch. A nested combiner is accepted here and validated on recursion.
fn branch_names_a_type(branch: &Value) -> bool {
    let Some(map) = branch.as_object() else {
        return branch.is_boolean();
    };
    map.contains_key("type")
        || map.contains_key("$ref")
        || ["anyOf", "oneOf", "allOf"]
            .iter()
            .any(|combiner| map.contains_key(*combiner))
}

fn schema_is_object_typed(map: &serde_json::Map<String, Value>) -> bool {
    match map.get("type") {
        Some(Value::String(t)) => t == "object",
        Some(Value::Array(types)) => types.iter().any(|v| v.as_str() == Some("object")),
        _ => false,
    }
}

fn schema_contains_null_type(schema: &Value) -> bool {
    schema
        .get("type")
        .and_then(Value::as_str)
        .map(|ty| ty == "null")
        .unwrap_or(false)
}

pub fn make_schema_nullable(schema: Value) -> Value {
    match schema {
        Value::Object(mut map) => {
            if let Some(Value::String(t)) = map.get("type").cloned() {
                if t != "null" {
                    map.insert(
                        "type".to_string(),
                        Value::Array(vec![Value::String(t), Value::String("null".to_string())]),
                    );
                }
                return Value::Object(map);
            }

            if let Some(Value::Array(mut types)) = map.get("type").cloned() {
                if !types.iter().any(|v| v.as_str() == Some("null")) {
                    types.push(Value::String("null".to_string()));
                }
                map.insert("type".to_string(), Value::Array(types));
                return Value::Object(map);
            }

            if let Some(Value::Array(mut any_of)) = map.get("anyOf").cloned() {
                if !any_of.iter().any(schema_contains_null_type) {
                    any_of.push(serde_json::json!({ "type": "null" }));
                }
                map.insert("anyOf".to_string(), Value::Array(any_of));
                return Value::Object(map);
            }

            serde_json::json!({
                "anyOf": [
                    Value::Object(map),
                    { "type": "null" }
                ]
            })
        }
        other => serde_json::json!({
            "anyOf": [
                other,
                { "type": "null" }
            ]
        }),
    }
}

fn normalize_strict_schema_keyword(key: &str, value: &Value) -> Value {
    match key {
        "properties" | "$defs" | "definitions" | "patternProperties" => match value {
            Value::Object(children) => Value::Object(
                children
                    .iter()
                    .map(|(child_key, child_value)| (child_key.clone(), strict_normalize_schema(child_value)))
                    .collect(),
            ),
            _ => strict_normalize_schema(value),
        },
        "allOf" | "anyOf" | "oneOf" | "prefixItems" => match value {
            Value::Array(items) => Value::Array(items.iter().map(strict_normalize_schema).collect()),
            _ => strict_normalize_schema(value),
        },
        _ => strict_normalize_schema(value),
    }
}

fn existing_required_keys(map: &serde_json::Map<String, Value>) -> HashSet<String> {
    map.get("required")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default()
}

fn normalize_required_properties(map: &mut serde_json::Map<String, Value>) {
    let Some(property_names) = map.get("properties").and_then(Value::as_object).map(|properties| {
        let mut names: Vec<String> = properties.keys().cloned().collect();
        names.sort();
        names
    }) else {
        return;
    };

    let existing_required = existing_required_keys(map);

    if let Some(Value::Object(properties)) = map.get_mut("properties") {
        for (prop_name, prop_schema) in properties.iter_mut() {
            if !existing_required.contains(prop_name) {
                *prop_schema = make_schema_nullable(prop_schema.clone());
            }
        }
    }

    map.insert(
        "required".to_string(),
        Value::Array(property_names.into_iter().map(Value::String).collect()),
    );
}

/// String `format` values accepted by OpenAI strict structured-output schemas.
/// Unknown formats (e.g. "uri") cause the API to reject the request, so they
/// are stripped during normalization.
const OPENAI_SUPPORTED_STRING_FORMATS: &[&str] = &[
    "date-time",
    "time",
    "date",
    "duration",
    "email",
    "hostname",
    "ipv4",
    "ipv6",
    "uuid",
];

fn is_supported_string_format(value: &Value) -> bool {
    value
        .as_str()
        .map(|s| OPENAI_SUPPORTED_STRING_FORMATS.contains(&s))
        .unwrap_or(false)
}

/// Keywords OpenAI's strict structured-output subset rejects. Every one of them
/// is legal JSON Schema — often the *useful* part of an MCP tool's parameter
/// contract — so dropping them silently would hand the model a weaker schema
/// with no trace of what was lost. Each removal is appended to the subschema's
/// `description` instead, where it still informs the model.
const STRICT_UNSUPPORTED_KEYWORDS: &[&str] = &[
    "pattern",
    "minLength",
    "maxLength",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "minItems",
    "maxItems",
    "uniqueItems",
    "multipleOf",
    "$schema",
    "examples",
    "default",
    "title",
    "$comment",
    "if",
    "then",
    "else",
    "not",
    "unevaluatedProperties",
    "unevaluatedItems",
    "patternProperties",
    "propertyNames",
    "contains",
    "minContains",
    "maxContains",
    "dependentRequired",
    "dependentSchemas",
    "contentEncoding",
    "contentMediaType",
    "contentSchema",
    "deprecated",
    "readOnly",
    "writeOnly",
    "minProperties",
    "maxProperties",
];

/// Render a removed constraint compactly for the description note.
fn compact_constraint(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| value.to_string())
}

pub fn strict_normalize_schema(schema: &Value) -> Value {
    fn normalize_map(map: &serde_json::Map<String, Value>) -> serde_json::Map<String, Value> {
        let mut out = serde_json::Map::new();
        for (key, value) in map {
            if key == "format" && !is_supported_string_format(value) {
                continue;
            }
            if STRICT_UNSUPPORTED_KEYWORDS.contains(&key.as_str()) {
                continue;
            }
            let normalized = normalize_strict_schema_keyword(key, value);
            out.insert(key.clone(), normalized);
        }

        // Fixed keyword order, not map order: the note is part of the prompt
        // cache, so it must be byte-identical between requests that carry the
        // same schema.
        let mut notes = String::new();
        for keyword in STRICT_UNSUPPORTED_KEYWORDS {
            if let Some(value) = map.get(*keyword) {
                notes.push_str(&format!(" ({keyword}: {})", compact_constraint(value)));
            }
        }
        if !notes.is_empty() {
            match out.get_mut("description") {
                Some(Value::String(description)) => description.push_str(&notes),
                Some(other) => {
                    let mut description = compact_constraint(other);
                    description.push_str(&notes);
                    out.insert("description".to_string(), Value::String(description));
                }
                None => {
                    out.insert("description".to_string(), Value::String(notes.trim_start().to_string()));
                }
            }
        }

        let is_object_typed = schema_is_object_typed(&out);
        normalize_required_properties(&mut out);

        if is_object_typed || out.contains_key("properties") {
            out.insert("additionalProperties".to_string(), Value::Bool(false));
        }

        out
    }

    match schema {
        Value::Object(map) => Value::Object(normalize_map(map)),
        Value::Array(items) => Value::Array(items.iter().map(strict_normalize_schema).collect()),
        _ => schema.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::{openai_compatible_schema, schema_supports_strict, strict_normalize_schema};
    use serde_json::json;

    #[test]
    fn strict_normalize_schema_marks_optional_properties_nullable_and_required() {
        let schema = json!({
            "type": "object",
            "properties": {
                "required_name": { "type": "string" },
                "optional_age": { "type": "integer" }
            },
            "required": ["required_name"]
        });

        let normalized = strict_normalize_schema(&schema);

        assert_eq!(
            normalized,
            json!({
                "type": "object",
                "properties": {
                    "required_name": { "type": "string" },
                    "optional_age": { "type": ["integer", "null"] }
                },
                "required": ["optional_age", "required_name"],
                "additionalProperties": false
            })
        );
    }

    /// Issue #711, reproduced independently against master before fixing: four
    /// constructs from a real MCP catalog that horon-agent marked `strict: true` and
    /// OpenAI then rejected, failing the entire tool catalog.
    ///
    /// Each is legal JSON Schema that Anthropic accepts, so the fix is to fail
    /// strict eligibility closed rather than to rewrite the schema.
    #[test]
    fn issue_711_constructs_openai_rejects_do_not_claim_strict() {
        let cases: &[(&str, serde_json::Value)] = &[
            (
                // mcp__cirqul__correct_memory: a branch that only adds a
                // constraint cannot satisfy strict object requirements.
                "constraint-only anyOf branch",
                serde_json::json!({
                    "type": "object",
                    "properties": { "memory_id": { "type": "string" } },
                    "anyOf": [ { "required": ["memory_id"] } ]
                }),
            ),
            (
                // mcp__cirqul__create_object: OpenAI wants a `type` key on a
                // branch even when an enum already pins the values.
                "enum-only anyOf branch without a type",
                serde_json::json!({
                    "type": "object",
                    "properties": {
                        "kind": { "anyOf": [ { "enum": ["a", "b"] }, { "type": "string" } ] }
                    }
                }),
            ),
            (
                "array with unconstrained items",
                serde_json::json!({
                    "type": "object",
                    "properties": { "tags": { "type": "array" } }
                }),
            ),
            (
                // `$defs` is stripped on some paths, so a surviving `$ref`
                // cannot be resolved by the validator.
                "unresolvable $ref",
                serde_json::json!({
                    "type": "object",
                    "properties": { "node": { "$ref": "#/$defs/missing" } }
                }),
            ),
        ];

        for (label, schema) in cases {
            assert!(
                !schema_supports_strict(&openai_compatible_schema(schema)),
                "{label} must not be sent as a strict schema"
            );
        }
    }
}
