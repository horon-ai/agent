//! One `mcp.json`, server by server.
//!
//! People paste an entry from the documentation of another program. One that
//! cannot be read must not take the others with it, and the spellings those
//! programs share are read as what they mean.

use super::protocol::McpServerConfig;
use serde_json::{Map, Value};
use std::collections::HashMap;

/// The servers of one file and what is wrong with the rest of it.
#[derive(Debug, Default)]
pub(super) struct Entries {
    pub(super) servers: HashMap<String, McpServerConfig>,
    pub(super) problems: Vec<String>,
}

impl Entries {
    /// Read the bytes of an `mcp.json`.
    pub(super) fn read(bytes: &[u8]) -> anyhow::Result<Self> {
        let file: Map<String, Value> = super::protocol::json(bytes)?;
        let mut entries = Self::default();
        let named: Vec<&Value> = ["servers", "mcpServers"]
            .iter()
            .filter_map(|key| file.get(*key))
            .collect();
        for servers in &named {
            entries.add(servers);
        }
        // `$schema` and the like say nothing about servers.
        if named.is_empty() && file.values().any(Value::is_object) {
            entries
                .problems
                .push("no `mcpServers`: the servers go under that key".to_string());
        }
        Ok(entries)
    }

    /// The servers of an `mcpServers` map.
    pub(super) fn of(servers: &Value) -> Self {
        let mut entries = Self::default();
        entries.add(servers);
        entries
    }

    fn add(&mut self, servers: &Value) {
        let Some(servers) = servers.as_object() else {
            self.problems
                .push("`mcpServers` is not an object with a name for each server".to_string());
            return;
        };
        for (name, entry) in servers {
            match serde_json::from_value(settled(entry.clone())) {
                Ok(server) => {
                    self.servers.insert(name.clone(), server);
                }
                Err(error) => self.problems.push(format!("server `{name}`: {error}")),
            }
        }
        self.problems.sort_unstable();
    }
}

/// `entry` in the form [`McpServerConfig`] reads.
fn settled(mut entry: Value) -> Value {
    let Some(fields) = entry.as_object_mut() else {
        return entry;
    };
    for other in ["httpUrl", "serverUrl"] {
        if !fields.contains_key("url")
            && let Some(url) = fields.remove(other)
        {
            fields.insert("url".to_string(), url);
        }
    }
    // `"args": "server.py"` is one argument. Text with spaces could be several.
    if let Some(Value::String(only)) = fields.get("args")
        && !only.contains(char::is_whitespace)
    {
        let only = only.clone();
        fields.insert("args".to_string(), serde_json::json!([only]));
    }
    // `"command": ["npx", "-y", "server"]` holds the arguments too.
    if let Some(Value::Array(words)) = fields.get("command")
        && let Some((command, first)) = words.split_first()
    {
        let (command, mut args) = (command.clone(), first.to_vec());
        if let Some(Value::Array(rest)) = fields.get("args") {
            args.extend(rest.iter().cloned());
        }
        fields.insert("command".to_string(), command);
        fields.insert("args".to_string(), Value::Array(args));
    }
    if let Some(Value::Array(args)) = fields.get_mut("args") {
        args.iter_mut().for_each(write_out);
    }
    for map in ["env", "headers"] {
        if let Some(Value::Object(values)) = fields.get_mut(map) {
            values.values_mut().for_each(write_out);
        }
    }
    entry
}

/// `"PORT": 8080` is the text `8080`.
fn write_out(value: &mut Value) {
    if value.is_number() || value.is_boolean() {
        *value = Value::String(value.to_string());
    }
}

/// Why `command` did not start, when it is a whole command line.
pub(super) fn spawn_failure(command: &str) -> String {
    let hint = match command.split_once(char::is_whitespace) {
        Some((program, _)) => format!(" (if the program is `{program}`, put the rest in `args`)"),
        None => String::new(),
    };
    format!("Failed to spawn MCP server: {command}{hint}")
}

#[cfg(test)]
mod tests {
    use super::Entries;

    #[test]
    fn a_bad_entry_leaves_the_others_and_common_spellings_are_read() {
        let read = Entries::read(
            br#"{"mcpServers": {
                "good": {"command": "a"},
                "bad": {"command": "b", "args": "-y pkg"},
                "text": "npx",
                "words": {"command": ["npx", "-y"], "args": ["pkg", 5], "env": {"PORT": 8080, "ON": true}},
                "gemini": {"httpUrl": "http://x/mcp"},
                "windsurf": {"serverUrl": "http://y/mcp"}
            }}"#,
        )
        .unwrap();
        assert_eq!(read.servers.len(), 4);
        assert_eq!(read.problems.len(), 2, "{:?}", read.problems);
        assert!(read.problems[0].starts_with("server `bad`"), "{:?}", read.problems);
        let words = &read.servers["words"];
        assert_eq!(
            (words.command.as_str(), words.args.join(" ").as_str()),
            ("npx", "-y pkg 5")
        );
        assert_eq!((words.env["PORT"].as_str(), words.env["ON"].as_str()), ("8080", "true"));
        assert_eq!(read.servers["gemini"].url.as_deref(), Some("http://x/mcp"));
        assert_eq!(read.servers["windsurf"].url.as_deref(), Some("http://y/mcp"));
    }

    #[test]
    fn a_file_without_the_key_says_so() {
        let problems = |text: &str| Entries::read(text.as_bytes()).unwrap().problems;
        assert!(problems(r#"{"github": {"command": "a"}}"#)[0].contains("no `mcpServers`"));
        assert!(problems(r#"{"mcpServers": []}"#)[0].contains("not an object"));
        assert!(problems(r#"{"$schema": "x"}"#).is_empty() && problems("{}").is_empty());
    }
}
