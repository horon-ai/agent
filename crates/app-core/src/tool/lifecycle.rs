//! Fields of the `TOOL_LIFECYCLE` log lines.
//!
//! A dispatch writes a `start` line and then a `done` or an `error` line.
//! What these fields say about a call is a pure function of the input and
//! the context, and neither changes between the two lines, so the dispatcher
//! builds the list once, lends it to the first line and relabels it for the
//! second.
//!
//! A field borrows from the input and the context instead of holding text of
//! its own: the list is one allocation, and a value is printed straight into
//! the line when the line is written.

use super::{ToolContext, ToolExecutionMode, path_policy};
use serde_json::Value;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Tell packages and telemetry that a call ran and how it ended. Returns its time
/// in whole milliseconds, which is what hooks and the log say.
pub(super) fn observe_end(ctx: &ToolContext, tool: &str, ok: bool, elapsed: Duration) -> u64 {
    let whole_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    crate::extensions::observer::tool_after(ctx, tool, ok, whole_ms);
    // `toolbox` hands the call to a tool that comes through here itself.
    if tool != crate::config::TOOLBOX_TOOL {
        crate::otel::tool_finished(&ctx.session_id, &ctx.tool_call_id, tool, ok, elapsed);
    }
    whole_ms
}

/// Log a call that `gate` refused before it ran, and tell telemetry. `detail` is
/// the gate's own words, which only the log gets.
pub(super) fn blocked(
    (tool, resolved_tool): (&str, &str),
    input: &Value,
    ctx: &ToolContext,
    gate: &'static str,
    detail: Option<&str>,
) {
    let mut fields = fields("blocked", tool, resolved_tool, input, ctx);
    fields.push(("block_reason", FieldValue::Text(detail.unwrap_or(gate))));
    crate::logging::event_warn("TOOL_LIFECYCLE", fields);
    crate::otel::tool_blocked(&ctx.session_id, &ctx.tool_call_id, resolved_tool, gate);
}

const PHASE_KEY: &str = "phase";

/// Room for every field of a `done` line: the call, the input, the timings
/// and the output sizes.
const FIELD_CAPACITY: usize = 32;

/// Inline buffer capacity for short owned strings (fits inside the 24-byte
/// `String`/`Vec` payload already required by [`FieldValue`]).
const INLINE_TEXT_CAP: usize = 23;

/// The text inputs a line reports the size of, each with its two field names.
const TEXT_SIZE_FIELDS: [(&str, &str, &str); 5] = [
    ("command", "command_bytes", "command_chars"),
    ("prompt", "prompt_bytes", "prompt_chars"),
    ("task", "task_bytes", "task_chars"),
    ("query", "query_bytes", "query_chars"),
    ("content", "content_bytes", "content_chars"),
];

/// The value of one lifecycle field, printed when its line is written.
pub(crate) enum FieldValue<'a> {
    /// Text that outlives the line: a name, an id, a phase, a reason.
    Text(&'a str),
    /// Short owned UTF-8 text stored inline without a heap allocation.
    Inline {
        len: u8,
        bytes: [u8; INLINE_TEXT_CAP],
    },
    /// Text made for this line.
    Owned(String),
    Count(usize),
    Millis(u64),
    Mode(ToolExecutionMode),
    /// The working directory, `none` without one.
    Cwd(Option<&'a Path>),
    /// The paths a call names, each as `key:path`, comma-joined.
    TouchedPaths(Vec<(&'static str, PathBuf)>),
}

impl fmt::Display for FieldValue<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text(text) => f.write_str(text),
            Self::Inline { len, bytes } => match std::str::from_utf8(&bytes[..usize::from(*len)]) {
                Ok(text) => f.write_str(text),
                Err(_) => Ok(()),
            },
            Self::Owned(text) => f.write_str(text),
            Self::Count(count) => write!(f, "{count}"),
            Self::Millis(millis) => write!(f, "{millis}"),
            Self::Mode(mode) => write!(f, "{mode:?}"),
            Self::Cwd(Some(path)) => write!(f, "{}", path.display()),
            Self::Cwd(None) => f.write_str("none"),
            Self::TouchedPaths(paths) => {
                for (index, (key, path)) in paths.iter().enumerate() {
                    if index > 0 {
                        f.write_str(",")?;
                    }
                    write!(f, "{key}:{}", path.display())?;
                }
                Ok(())
            }
        }
    }
}

/// Format object keys sorted and comma-joined once, into an inline buffer when
/// short or a single owned `String` otherwise, so the lifecycle fields never
/// borrow `input` across `Tool::execute` and never re-sort on `done`/`error`.
fn format_sorted_keys<'k>(keys: impl Iterator<Item = &'k String> + Clone) -> FieldValue<'static> {
    let mut total_len = 0usize;
    let mut count = 0usize;
    for key in keys.clone() {
        total_len += key.len();
        count += 1;
    }
    if count == 0 {
        return FieldValue::Text("");
    }
    total_len += count - 1;
    if total_len <= INLINE_TEXT_CAP {
        let mut bytes = [0u8; INLINE_TEXT_CAP];
        let mut pos = 0usize;
        let mut push = |key: &str| {
            if pos > 0 {
                bytes[pos] = b',';
                pos += 1;
            }
            let end = pos + key.len();
            bytes[pos..end].copy_from_slice(key.as_bytes());
            pos = end;
        };
        if keys.clone().is_sorted() {
            for key in keys {
                push(key);
            }
        } else {
            let mut sorted = keys.collect::<Vec<_>>();
            sorted.sort_unstable();
            for key in sorted {
                push(key);
            }
        }
        return FieldValue::Inline { len: pos as u8, bytes };
    }
    let mut out = String::with_capacity(total_len);
    if keys.clone().is_sorted() {
        for (index, key) in keys.enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push_str(key);
        }
    } else {
        let mut sorted = keys.collect::<Vec<_>>();
        sorted.sort_unstable();
        for (index, key) in sorted.into_iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push_str(key);
        }
    }
    FieldValue::Owned(out)
}

/// The fields of one lifecycle line, in the order they were added.
pub(super) type Fields<'a> = Vec<(&'static str, FieldValue<'a>)>;

/// The fields every lifecycle line of one call carries, `phase` first.
pub(super) fn fields<'a>(
    phase: &'a str,
    requested_name: &'a str,
    resolved_name: &'a str,
    input: &Value,
    ctx: &'a ToolContext,
) -> Fields<'a> {
    let mut fields = Vec::with_capacity(FIELD_CAPACITY);
    fields.extend([
        (PHASE_KEY, FieldValue::Text(phase)),
        ("tool_name", FieldValue::Text(requested_name)),
        ("resolved_tool_name", FieldValue::Text(resolved_name)),
        ("session_id", FieldValue::Text(&ctx.session_id)),
        ("message_id", FieldValue::Text(&ctx.message_id)),
        ("tool_call_id", FieldValue::Text(&ctx.tool_call_id)),
        ("execution_mode", FieldValue::Mode(ctx.execution_mode)),
        ("cwd", FieldValue::Cwd(ctx.working_dir.as_deref())),
        ("input_json_bytes", FieldValue::Count(json_len(input))),
    ]);

    if let Some(object) = input.as_object() {
        fields.push(("input_keys", format_sorted_keys(object.keys())));

        let touched_paths = path_policy::touched_paths(input, ctx);
        if !touched_paths.is_empty() {
            let count = touched_paths.len();
            fields.push(("touched_paths", FieldValue::TouchedPaths(touched_paths)));
            fields.push(("touched_path_count", FieldValue::Count(count)));
        }

        for (text_key, bytes_key, chars_key) in TEXT_SIZE_FIELDS {
            if let Some(text) = object.get(text_key).and_then(Value::as_str) {
                fields.push((bytes_key, FieldValue::Count(text.len())));
                fields.push((chars_key, FieldValue::Count(text.chars().count())));
            }
        }
    }

    fields
}

/// The list as borrowed pairs, for a line that leaves the list in place.
pub(super) fn borrowed<'f, 'a>(
    fields: &'f [(&'static str, FieldValue<'a>)],
) -> impl Iterator<Item = (&'static str, &'f FieldValue<'a>)> {
    fields.iter().map(|(key, value)| (*key, value))
}

/// Relabel a list built by [`fields`] for a later line of the same call.
pub(super) fn set_phase<'a>(fields: &mut [(&'static str, FieldValue<'a>)], phase: &'a str) {
    if let Some((_, value)) = fields.iter_mut().find(|(key, _)| *key == PHASE_KEY) {
        *value = FieldValue::Text(phase);
    }
}

/// Length in bytes of `value` as compact JSON: the length of what
/// `serde_json::to_string` returns, counted without building the text.
fn json_len(value: &Value) -> usize {
    struct Count(usize);

    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }

        fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
            self.0 += bytes.len();
            Ok(())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut count = Count(0);
    match serde_json::to_writer(&mut count, value) {
        Ok(()) => count.0,
        // The text form reported an empty string, so 0, for a value it could
        // not write.
        Err(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn context(working_dir: Option<&str>) -> ToolContext {
        ToolContext {
            session_id: "session-1".to_string(),
            message_id: "message-1".to_string(),
            tool_call_id: "call-1".to_string(),
            working_dir: working_dir.map(PathBuf::from),
            stdin_request_tx: None,
            graceful_shutdown_signal: None,
            execution_mode: ToolExecutionMode::Direct,
        }
    }

    fn text_len(value: &Value) -> usize {
        serde_json::to_string(value).expect("a JSON value serializes").len()
    }

    /// The fields as the text a line carries.
    fn rendered(fields: &[(&'static str, FieldValue<'_>)]) -> Vec<(String, String)> {
        fields
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn fields_keep_their_names_order_and_values() {
        let input = json!({"zeta": 1, "file_path": "notes/a.txt", "content": "héllo", "command": "ls"});
        let touched = Path::new("/work").join("notes/a.txt");
        let expected = [
            ("phase", "start".to_string()),
            ("tool_name", "write_alias".to_string()),
            ("resolved_tool_name", "write".to_string()),
            ("session_id", "session-1".to_string()),
            ("message_id", "message-1".to_string()),
            ("tool_call_id", "call-1".to_string()),
            ("execution_mode", "Direct".to_string()),
            ("cwd", "/work".to_string()),
            ("input_json_bytes", text_len(&input).to_string()),
            ("input_keys", "command,content,file_path,zeta".to_string()),
            ("touched_paths", format!("file_path:{}", touched.display())),
            ("touched_path_count", "1".to_string()),
            ("command_bytes", "2".to_string()),
            ("command_chars", "2".to_string()),
            ("content_bytes", "6".to_string()),
            ("content_chars", "5".to_string()),
        ]
        .map(|(key, value)| (key.to_string(), value));

        let ctx = context(Some("/work"));
        let built = fields("start", "write_alias", "write", &input, &ctx);

        assert_eq!(rendered(&built), expected);
    }
}
