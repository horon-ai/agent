//! Arguments sent under a neighbouring name.
//!
//! Every coding agent has a tool that reads a file, and each calls the file
//! something else: `path`, `file_path`, `filePath`. A model that mixes them up
//! names an argument the tool does not have, and the call fails although nothing
//! about it is unclear. The name is settled here, before the approval and path
//! gates read the arguments.

use serde_json::{Map, Value};

/// Names that mean one thing in the tools a model has seen.
const SAME: [&[&str]; 7] = [
    &["path", "filepath", "file", "filename"],
    &["oldstring", "oldstr", "oldtext"],
    &["newstring", "newstr", "newtext"],
    &["command", "cmd"],
    &["content", "contents", "filetext"],
    &["cwd", "workdir", "workingdirectory", "workingdir"],
    &["intent", "description"],
];

/// Arguments that mean what they say even where a tool can do without them.
const CLEAR: [&str; 4] = ["oldstring", "newstring", "cwd", "intent"];

/// `input` with each such argument under the name `schema` gives it, and what
/// changed. `None` when nothing did.
///
/// An argument is renamed only when the schema does not know it and the one it
/// stands for is not there too. Beyond spelling (`filePath`), that one must be
/// required or [`CLEAR`]: an unknown argument beside an optional one may be a
/// mistake of another kind.
pub(super) fn settle(schema: &Value, input: &Value) -> Option<(Value, Vec<String>)> {
    let mut settled = None;
    let mut changes = Vec::new();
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
    // Two arguments that both could be meant on the sender's side leave the
    // call as it is.
    let rival = object.keys().any(|other| {
        other != key && !properties.contains_key(other) && {
            let other = plain(other);
            other == sent || group.is_some_and(|group| group.contains(&other.as_str()))
        }
    });
    if rival {
        return None;
    }
    let required = |name: &str| {
        schema["required"]
            .as_array()
            .is_some_and(|names| names.iter().any(|required| required == name))
    };
    let mut missing = properties.keys().map(String::as_str).filter(|name| {
        let wanted = plain(name);
        let same = group.is_some_and(|group| group.contains(&wanted.as_str()));
        !object.contains_key(*name) && (wanted == sent || same && (required(name) || CLEAR.contains(&wanted.as_str())))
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
