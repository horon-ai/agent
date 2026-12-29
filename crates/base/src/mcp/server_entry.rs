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
        let named: Vec<(&str, &Value)> = ["servers", "mcpServers"]
            .iter()
            .filter_map(|key| file.get(*key).map(|value| (*key, value)))
            .collect();
        for (key, servers) in &named {
            entries.add(key, servers);
        }
        // `$schema` and the like say nothing about servers; any other top-level
        // key (including a bare single-server `command`/`url` entry) means the
        // `mcpServers` wrapper is missing.
        if named.is_empty() && file.keys().any(|key| !key.starts_with('$')) {
            entries
                .problems
                .push("no `mcpServers`: the servers go under that key".to_string());
        }
        Ok(entries)
    }

    /// The servers of an `mcpServers` map.
    pub(super) fn of(servers: &Value) -> Self {
        let mut entries = Self::default();
        entries.add("mcpServers", servers);
        entries
    }

    fn add(&mut self, key: &str, servers: &Value) {
        let Some(servers) = servers.as_object() else {
            self.problems
                .push(format!("`{key}` is not an object with a name for each server"));
            return;
        };
        for (name, entry) in servers {
            match serde_json::from_value(settled(entry.clone())) {
                Ok(server) => {
                    self.servers.insert(name.clone(), server);
                }
                Err(error) => {
                    let shown = sanitize_label(name);
                    let detail = sanitize_serde_error(&error.to_string());
                    self.problems.push(format!("server `{shown}`: {detail}"));
                }
            }
        }
        self.problems.sort_unstable();
    }
}

/// Remove control characters and backticks from a server name before displaying
/// it in diagnostics, and scrub secret patterns.
fn sanitize_label(name: &str) -> String {
    crate::message::redact_secrets(name)
        .chars()
        .filter(|ch| !ch.is_control())
        .map(|ch| if ch == '`' { '\'' } else { ch })
        .collect()
}

/// Scrub quoted raw string values from `serde_json::Error` text so malformed
/// `headers`, `env`, `args`, or URL entries never leak secrets through `/mcp`,
/// CLI stderr, or logs, then redact any remaining secret patterns and control
/// characters.
fn sanitize_serde_error(raw: &str) -> String {
    let mut stripped = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            // Drop the quoted string payload (and any single space right after
            // `string`) so `invalid type: string "<secret>", expected a map`
            // becomes `invalid type: string, expected a map`.
            if stripped.ends_with("string ") {
                stripped.pop();
            }
            while let Some(inner) = chars.next() {
                if inner == '\\' {
                    chars.next();
                } else if inner == '"' {
                    break;
                }
            }
            continue;
        }
        if !ch.is_control() {
            stripped.push(ch);
        }
    }
    crate::message::redact_secrets(&stripped)
}

/// `entry` in the form [`McpServerConfig`] reads.
fn settled(mut entry: Value) -> Value {
    let Some(fields) = entry.as_object_mut() else {
        return entry;
    };
    let has_url = fields
        .get("url")
        .and_then(Value::as_str)
        .is_some_and(|url| !url.trim().is_empty());
    for other in ["httpUrl", "serverUrl"] {
        if !has_url && let Some(url) = fields.remove(other) {
            fields.insert("url".to_string(), url);
            break;
        }
    }
    // `"args": ""` is empty; `"args": "server.py"` is one argument. Text with
    // whitespace could be several arguments, so keep it as a string to reject.
    if let Some(Value::String(only)) = fields.get("args") {
        if only.is_empty() {
            fields.insert("args".to_string(), Value::Array(Vec::new()));
        } else if !only.contains(char::is_whitespace) {
            let only = only.clone();
            fields.insert("args".to_string(), serde_json::json!([only]));
        }
    }
    // `"command": ["npx", "-y", "server"]` holds the arguments too. Never
    // overwrite a non-array `args` (such as a space-separated string or number)
    // so invalid `args` values are still reported instead of silently dropped.
    if let Some(Value::Array(words)) = fields.get("command")
        && let Some((command, first)) = words.split_first()
        && matches!(fields.get("args"), None | Some(Value::Array(_)))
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
    let hint = match command.trim().split_once(char::is_whitespace) {
        Some((program, _)) => format!(" (if the program is `{program}`, put the rest in `args`)"),
        None => String::new(),
    };
    format!("Failed to spawn MCP server: {command}{hint}")
}

#[cfg(test)]
mod tests {
    use super::{Entries, spawn_failure};

    #[test]
    fn a_bad_entry_leaves_the_others_and_common_spellings_are_read() {
        let read = Entries::read(
            br#"{"mcpServers": {
                "good": {"command": "a", "args": ""},
                "bad": {"command": "b", "args": "-y pkg"},
                "array_bad_args": {"command": ["npx", "-y"], "args": "--port 8080"},
                "text": "npx",
                "words": {"command": ["npx", "-y"], "args": ["pkg", 5], "env": {"PORT": 8080, "ON": true}},
                "gemini": {"url": null, "httpUrl": "http://x/mcp"},
                "windsurf": {"serverUrl": "http://y/mcp"}
            }}"#,
        )
        .unwrap();
        assert_eq!(read.servers.len(), 4);
        assert!(read.servers["good"].args.is_empty(), "{:?}", read.servers["good"].args);
        assert_eq!(read.problems.len(), 3, "{:?}", read.problems);
        assert!(
            read.problems.iter().any(|p| p.starts_with("server `array_bad_args`")),
            "{:?}",
            read.problems
        );
        assert!(
            read.problems.iter().any(|p| p.starts_with("server `bad`")),
            "{:?}",
            read.problems
        );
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
    fn entry_errors_never_leak_raw_secret_values() {
        let read = Entries::read(
            br#"{"mcpServers": {
                "api_bearer": {"url": "https://api.example/mcp", "headers": "Authorization: Bearer sk-ant-api03-SUPERSECRET12345"},
                "api_basic": {"url": "https://api.example/mcp", "headers": "Authorization: Basic dXNlcjpwYXNz"},
                "cli_tok": {"command": "npx", "args": "-y server --token=ghp_123456789012345678901234"},
                "url_cred": "https://alice:hunter2@host.example/mcp?api_key=topsecret"
            }}"#,
        )
        .unwrap();
        assert!(read.servers.is_empty());
        assert_eq!(read.problems.len(), 4, "{:?}", read.problems);
        let joined = read.problems.join("\n");
        for secret in [
            "sk-ant-api03-SUPERSECRET12345",
            "dXNlcjpwYXNz",
            "ghp_123456789012345678901234",
            "hunter2",
            "topsecret",
        ] {
            assert!(!joined.contains(secret), "secret leaked in diagnostics: {joined}");
        }
    }

    #[test]
    fn a_file_without_the_key_says_so_and_spawn_failure_hints_args() {
        let problems = |text: &str| Entries::read(text.as_bytes()).unwrap().problems;
        assert!(problems(r#"{"github": {"command": "a"}}"#)[0].contains("no `mcpServers`"));
        assert!(problems(r#"{"command": "npx", "args": ["-y", "srv"]}"#)[0].contains("no `mcpServers`"));
        assert!(problems(r#"{"url": "https://mcp.example/sse"}"#)[0].contains("no `mcpServers`"));
        assert!(problems(r#"{"mcpServers": []}"#)[0].contains("`mcpServers` is not an object"));
        assert!(problems(r#"{"servers": []}"#)[0].contains("`servers` is not an object"));
        assert!(problems(r#"{"$schema": "x"}"#).is_empty() && problems("{}").is_empty());

        let hinted = spawn_failure("  npx -y server");
        assert!(hinted.contains("`npx`") && hinted.contains("`args`"), "{hinted}");
        assert!(!spawn_failure("npx").contains("`args`"));
    }
}
