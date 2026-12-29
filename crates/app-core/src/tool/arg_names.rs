//! Arguments sent under a neighbouring name.
//!
//! Every coding agent has a tool that reads a file, and each calls the file
//! something else: `path`, `file_path`, `filePath`. A model that mixes them up
//! names an argument the tool does not have, and the call fails although nothing
//! about it is unclear. The name is settled here, before the approval and path
//! gates read the arguments.

use serde_json::{Map, Value};

/// Names that mean one thing in the tools a model has seen.
const SAME: [&[&str]; 13] = [
    &["path", "filepath", "file", "filename", "absolutepath", "dirpath"],
    &["oldstring", "oldstr", "oldtext"],
    &["newstring", "newstr", "newtext"],
    &["command", "cmd"],
    &["content", "contents", "filetext"],
    &["cwd", "workdir", "workingdirectory", "workingdir"],
    &["intent", "description", "explanation"],
    &["runinbackground", "isbackground"],
    &["task", "prompt"],
    &["agent", "subagenttype", "agenttype"],
    &["multi", "multiselect"],
    &["patchtext", "patch", "diff"],
    &["query", "q", "searchquery", "searchterm"],
];

/// Arguments that mean what they say even where a tool can do without them.
const CLEAR: [&str; 6] = ["oldstring", "newstring", "cwd", "intent", "agent", "runinbackground"];

/// Names that no other mistake looks like, so that they stand for an argument
/// the tool can do without as well.
const PLAIN_SENT: [&str; 3] = ["absolutepath", "dirpath", "multiselect"];

/// `input` with each such argument under the name `schema` gives it, and what
/// changed. `None` when nothing did.
///
/// An argument is renamed only when the schema does not know it and the one it
/// stands for is not there too. Beyond spelling (`filePath`), that one must be
/// required or [`CLEAR`], or the name sent one of [`PLAIN_SENT`]: an unknown argument beside an optional one may be a
/// mistake of another kind.
pub(super) fn settle(schema: &Value, input: &Value) -> Option<(Value, Vec<String>)> {
    let listed = one_of_many(schema, input);
    let mut settled = listed.clone();
    let mut changes = Vec::new();
    if settled.is_some() {
        changes.push("put the one item in its list".to_string());
    }
    let input = listed.as_ref().unwrap_or(input);
    walk(schema, input, &mut Vec::new(), &mut |at, from, to| {
        let root = settled.get_or_insert_with(|| input.clone());
        let place = at.iter().try_fold(root, |value, step| match step {
            Step::Key(key) => value.get_mut(key.as_str()),
            Step::Index(index) => value.get_mut(*index),
        });
        let Some(Value::Object(object)) = place else { return };
        if let Some(value) = object.remove(from) {
            object.insert(to.to_string(), value);
            changes.push(format!("renamed `{from}` to `{to}`"));
        }
    });
    settled.map(|settled| (settled, changes))
}

/// `{prompt, subagent_type}` as the only item of the `tasks` the tool takes, and
/// `{question, options}` of its `questions`: other agents hand out one to a call.
fn one_of_many(schema: &Value, input: &Value) -> Option<Value> {
    [("tasks", "task"), ("questions", "question")]
        .iter()
        .find_map(|(list, text)| one_of(schema, input, list, text))
}

fn one_of(schema: &Value, input: &Value, list: &str, text: &str) -> Option<Value> {
    let listed = schema.get("properties")?.get(list)?;
    if listed.get("type").and_then(Value::as_str) != Some("array") {
        return None;
    }
    let required = schema
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(|required| required.iter().any(|name| name.as_str() == Some(list)));
    if !required {
        return None;
    }
    let props = schema.get("properties")?.as_object()?;
    let item = listed.pointer("/items/properties")?.as_object()?;
    let sent = input.as_object()?;
    if sent.contains_key(list) || !item.contains_key(text) {
        return None;
    }
    let part = |key: &str| {
        if props.contains_key(key) {
            return None;
        }
        let key = plain(key);
        SAME.iter()
            .find(|group| group.contains(&key.as_str()))
            .and_then(|group| item.keys().find(|name| group.contains(&plain(name).as_str())))
            .or_else(|| item.keys().find(|name| plain(name) == key))
    };
    if !sent
        .iter()
        .any(|(key, value)| value.is_string() && part(key).is_some_and(|name| name == text))
    {
        return None;
    }
    let (one, mut settled): (Map<_, _>, Map<_, _>) = sent.clone().into_iter().partition(|(key, _)| part(key).is_some());
    settled.insert(list.to_string(), Value::Array(vec![Value::Object(one)]));
    Some(Value::Object(settled))
}

#[derive(Clone)]
enum Step {
    Key(String),
    Index(usize),
}

fn walk(schema: &Value, input: &Value, at: &mut Vec<Step>, rename: &mut impl FnMut(&[Step], &str, &str)) {
    match input {
        Value::Object(object) => {
            let Some(properties) = schema["properties"].as_object() else {
                return;
            };
            for (key, value) in object {
                if let Some(property) = properties.get(key) {
                    if value.is_object() || value.is_array() {
                        at.push(Step::Key(key.clone()));
                        walk(property, value, at, rename);
                        at.pop();
                    }
                } else if let Some(name) = meant(schema, properties, object, key) {
                    rename(at, key, name);
                }
            }
        }
        Value::Array(items) if schema["items"].is_object() => {
            for (index, item) in items.iter().enumerate() {
                at.push(Step::Index(index));
                walk(&schema["items"], item, at, rename);
                at.pop();
            }
        }
        _ => {}
    }
}

/// The argument `key` stands for, when exactly one is missing that it can be.
fn meant<'a>(
    schema: &Value,
    properties: &'a Map<String, Value>,
    object: &Map<String, Value>,
    key: &str,
) -> Option<&'a str> {
    let sent = plain(key);
    let group = SAME.iter().find(|group| group.contains(&sent.as_str()));
    let required = |name: &str| {
        schema["required"]
            .as_array()
            .is_some_and(|names| names.iter().any(|required| required == name))
    };
    let is_patch_alias = |name: &str| matches!(name, "input" | "patch" | "diff" | "patchtext");
    let patch_context = required("patch_text") && is_patch_alias(&sent);
    // Two arguments that both could be meant on the sender's side leave the
    // call as it is.
    let rival = object.keys().any(|other| {
        other != key && !properties.contains_key(other) && {
            let other = plain(other);
            other == sent
                || group.is_some_and(|group| group.contains(&other.as_str()))
                || (patch_context && is_patch_alias(&other))
        }
    });
    if rival {
        return None;
    }
    let mut missing = properties.keys().map(String::as_str).filter(|name| {
        let wanted = plain(name);
        let same = group.is_some_and(|group| group.contains(&wanted.as_str()));
        let sure = required(name) || CLEAR.contains(&wanted.as_str()) || PLAIN_SENT.contains(&sent.as_str());
        !object.contains_key(*name) && (wanted == sent || same && sure)
    });
    if let Some(name) = missing.next() {
        return missing.next().is_none().then_some(name);
    }
    // `edit` in hashline mode also accepts replacement pairs beside `ops`.
    let is_hashline_edit =
        properties.contains_key("ops") && properties.contains_key("file_path") && properties.contains_key("move_to");
    if is_hashline_edit
        && let Some(name) = [("oldstring", "old_string"), ("newstring", "new_string")]
            .iter()
            .find_map(|(plain, name)| group.is_some_and(|group| group.contains(plain)).then_some(*name))
    {
        return (key != name && !object.contains_key(name)).then_some(name);
    }
    // Codex sends `apply_patch` payloads under `input`; map it one-way only
    // when `patch_text` is required so unrelated tools declaring `input` are
    // never rewritten from `patch` or `diff`.
    if sent == "input" && required("patch_text") && !object.contains_key("patch_text") {
        return properties.keys().map(String::as_str).find(|name| *name == "patch_text");
    }
    None
}

/// `filePath`, `file_path` and `file-path` alike.
fn plain(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|letter| letter.to_ascii_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::settle;
    use serde_json::{Value, json};

    fn schema() -> Value {
        let text = json!({"type": "string"});
        json!({
            "type": "object",
            "required": ["file_path"],
            "properties": {
                "file_path": text, "start_line": {"type": "integer"}, "old_string": text, "new_string": text,
                "content": text, "cwd": text, "intent": text,
                "edits": {"type": "array", "items": {
                    "type": "object", "required": ["old_string"],
                    "properties": {"old_string": text, "new_string": text},
                }},
            },
        })
    }

    #[test]
    fn a_neighbouring_name_becomes_the_one_the_tool_has() {
        let settled = |input| settle(&schema(), &input).map(|(input, _)| input);
        for name in ["path", "filePath", "file", "filename"] {
            let mut input = json!({"startLine": 3});
            input[name] = json!("a.rs");
            assert_eq!(
                settled(input),
                Some(json!({"file_path": "a.rs", "start_line": 3})),
                "{name}"
            );
        }
        assert_eq!(
            settled(json!({"file_path": "a.rs", "edits": [{"old_str": "a", "new_str": "b"}]})),
            Some(json!({"file_path": "a.rs", "edits": [{"old_string": "a", "new_string": "b"}]}))
        );
        assert_eq!(
            settled(json!({"file_path": "a.rs", "workdir": "src", "description": "look"})),
            Some(json!({"file_path": "a.rs", "cwd": "src", "intent": "look"}))
        );
    }

    #[test]
    fn an_edit_by_replacement_is_understood_beside_anchored_ops() {
        let schema = json!({
            "type": "object",
            "properties": {"file_path": {}, "move_to": {}, "ops": {}},
            "required": ["file_path"],
        });
        let settled = |input| settle(&schema, &input).map(|(input, _)| input);
        let known = json!({"file_path": "a.rs", "old_string": "a", "new_string": "b"});
        assert_eq!(settled(known.clone()), None);
        assert_eq!(
            settled(json!({"path": "a.rs", "old_str": "a", "newString": "b"})),
            Some(known)
        );
        // Rival aliases for the same replacement field must not silently overwrite each other.
        assert_eq!(
            settled(json!({"file_path": "a.rs", "old_str": "a", "old_text": "b", "new_str": "c"})),
            Some(json!({"file_path": "a.rs", "old_str": "a", "old_text": "b", "new_string": "c"}))
        );
        // Other schemas that declare `ops` (such as `ast_edit` or MCP tools) must not be hijacked.
        let other_ops = json!({"type": "object", "properties": {"ops": {}, "new_text": {}}});
        assert_eq!(
            settle(&other_ops, &json!({"old_str": "a", "newText": "b"})).map(|(input, _)| input),
            Some(json!({"old_str": "a", "new_text": "b"}))
        );
        // Open/free-form schemas (SDK custom tools, schemaless MCP tools) keep `description` intact.
        assert_eq!(
            settle(&json!({"type": "object"}), &json!({"description": "ticket body"})),
            None
        );
    }

    #[test]
    fn a_path_under_another_spelling_is_understood() {
        let schema = json!({"type": "object", "properties": {"file_path": {}, "limit": {}}, "required": ["file_path"]});
        assert_eq!(
            settle(&schema, &json!({"absolute_path": "/a.rs"})).map(|(input, _)| input),
            Some(json!({"file_path": "/a.rs"}))
        );
        let folder = json!({"type": "object", "properties": {"path": {}, "ignore": {}}});
        let settled = |input| settle(&folder, &input).map(|(input, _)| input);
        assert_eq!(settled(json!({"dir_path": "src"})), Some(json!({"path": "src"})));
        assert_eq!(
            settled(json!({"file": "src"})),
            None,
            "may be a mistake of another kind"
        );
    }

    #[test]
    fn a_patch_under_another_name_is_understood() {
        let schema = json!({"properties": {"intent": {}, "patch_text": {}}, "required": ["patch_text"]});
        for name in ["input", "patch", "diff"] {
            assert_eq!(
                settle(&schema, &json!({name: "*** Begin Patch"})).map(|(input, _)| input),
                Some(json!({"patch_text": "*** Begin Patch"}))
            );
        }
        // Rival keys must not silently pick one.
        assert_eq!(settle(&schema, &json!({"input": "a", "patch": "b"})), None);
        // Unrelated external schemas with required `input` must never rewrite `patch` or `diff`.
        let external = json!({"properties": {"input": {}}, "required": ["input"]});
        assert_eq!(settle(&external, &json!({"patch": "x"})), None);
        assert_eq!(settle(&external, &json!({"diff": "x"})), None);
    }

    #[test]
    fn a_question_of_another_agent_may_take_several_answers() {
        let schema = json!({"properties": {"questions": {"items": {"properties": {"question": {}, "multi": {}}}}}});
        assert_eq!(
            settle(
                &schema,
                &json!({"questions": [{"question": "Which?", "multiSelect": true}]})
            )
            .map(|(input, _)| input),
            Some(json!({"questions": [{"question": "Which?", "multi": true}]}))
        );
    }

    #[test]
    fn a_shell_call_of_another_agent_is_understood() {
        let schema = json!({
            "type": "object",
            "properties": {"command": {}, "intent": {}, "run_in_background": {}},
            "required": ["command"],
        });
        assert_eq!(
            settle(
                &schema,
                &json!({"command": "ls", "explanation": "look", "isBackground": false})
            )
            .map(|(input, _)| input),
            Some(json!({"command": "ls", "intent": "look", "run_in_background": false}))
        );
    }

    #[test]
    fn one_question_is_understood_where_a_list_is_taken() {
        let schema = json!({
            "properties": {"intent": {}, "questions": {"type": "array", "items": {
                "properties": {"question": {}, "header": {}, "options": {}, "multi": {}},
            }}},
            "required": ["questions"],
        });
        let sent = json!({"question": "Which?", "options": ["a", "b"], "multiSelect": true, "intent": "pick"});
        assert_eq!(
            settle(&schema, &sent).map(|(input, _)| input),
            Some(
                json!({"intent": "pick", "questions": [{"question": "Which?", "options": ["a", "b"], "multi": true}]})
            )
        );

        let search_schema = json!({
            "type": "object",
            "properties": {"query": {"type": "string"}},
            "required": ["query"],
        });
        assert_eq!(
            settle(&search_schema, &json!({"q": "rust"})).map(|(input, _)| input),
            Some(json!({"query": "rust"}))
        );
        assert_eq!(
            settle(&search_schema, &json!({"search_query": "rust"})).map(|(input, _)| input),
            Some(json!({"query": "rust"}))
        );
        assert_eq!(settle(&search_schema, &json!({"query": "a", "q": "b"})), None);
        assert_eq!(settle(&search_schema, &json!({"q": "a", "search_query": "b"})), None);
    }

    #[test]
    fn one_task_is_understood_where_a_list_is_taken() {
        let schema = json!({
            "type": "object",
            "properties": {
                "intent": {},
                "context": {},
                "tasks": {"type": "array", "items": {
                    "type": "object",
                    "properties": {"agent": {}, "name": {}, "task": {}},
                    "required": ["task"],
                }},
            },
            "required": ["tasks"],
        });
        let settled = |input| settle(&schema, &input).map(|(input, _)| input);
        assert_eq!(
            settled(json!({"description": "look", "prompt": "find it", "subagent_type": "general"})),
            Some(json!({"intent": "look", "tasks": [{"task": "find it", "agent": "general"}]}))
        );
        // Sending both `intent` and `description` must not silently drop `description`.
        assert_eq!(
            settled(json!({"intent": "keep", "description": "extra", "prompt": "find it"})),
            Some(json!({"intent": "keep", "description": "extra", "tasks": [{"task": "find it"}]}))
        );
        assert_eq!(
            settled(json!({"tasks": [{"prompt": "find it"}]})),
            Some(json!({"tasks": [{"task": "find it"}]}))
        );
        assert_eq!(settled(json!({"tasks": [{"task": "find it"}]})), None);
        assert_eq!(settled(json!({"intent": "look"})), None);

        // An external schema with optional `tasks` or declared top-level
        // `prompt`/`name`/`description` must never be rewritten.
        let custom_schema = json!({
            "type": "object",
            "properties": {
                "description": {"type": "string"},
                "prompt": {"type": "string"},
                "name": {"type": "string"},
                "tasks": {"type": "array", "items": {
                    "type": "object",
                    "properties": {"name": {"type": "string"}, "task": {"type": "string"}},
                    "required": ["task"],
                }},
            },
        });
        assert_eq!(
            settle(
                &custom_schema,
                &json!({"description": "sprint 1", "prompt": "hello", "name": "plan"})
            ),
            None
        );
    }

    #[test]
    fn a_name_that_could_mean_something_else_stays() {
        for input in [
            json!({"file_path": "a.rs", "start_line": 3}),
            // The argument it would be is there already.
            json!({"file_path": "a.rs", "path": "b.rs"}),
            // Which of the two is the file?
            json!({"path": "a.rs", "file": "b.rs"}),
            // `content` is optional here.
            json!({"file_path": "a.rs", "contents": "x"}),
            json!({"file_path": "a.rs", "colour": "red"}),
        ] {
            assert_eq!(settle(&schema(), &input), None, "{input}");
        }
    }
}
