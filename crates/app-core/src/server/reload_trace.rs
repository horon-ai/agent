use anyhow::Result;
use serde_json::{Map, Value};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

/// Hard cap on a single reload-trace file. Reload tracing is meant to capture a
/// handful of lifecycle events per reload; a healthy trace is a few KB. A stuck
/// reload loop (e.g. a hung e2e harness re-receiving the same signal) can
/// otherwise append `signal_received` lines without bound and, because the test
/// home lives on a RAM-backed tmpfs, balloon a single `.jsonl` to multiple GiB,
/// starving the machine of memory and throttling concurrent builds. Capping the
/// file keeps a runaway emitter from taking down the host; once the cap is hit
/// we stop appending and log once per path.
const MAX_TRACE_FILE_BYTES: u64 = 16 * 1024 * 1024;

fn sanitize_file_component(value: &str) -> String {
    let sanitized: String = value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "unknown".to_string()
    } else {
        sanitized
    }
}

fn trace_dir() -> Result<std::path::PathBuf> {
    Ok(crate::storage::horon_agent_dir()?.join("reload-traces"))
}

pub(super) fn trace_path(reload_id: &str) -> Result<std::path::PathBuf> {
    Ok(trace_dir()?.join(format!("{}.jsonl", sanitize_file_component(reload_id))))
}

pub(super) fn record(reload_id: &str, phase: &str, mut fields: Map<String, Value>) {
    let path = match trace_path(reload_id) {
        Ok(path) => path,
        Err(error) => {
            crate::logging::warn(&format!(
                "reload trace: failed to resolve trace path reload_id={} phase={}: {}",
                reload_id, phase, error
            ));
            return;
        }
    };

    if let Some(parent) = path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        crate::logging::warn(&format!(
            "reload trace: failed to create trace dir reload_id={} phase={} path={}: {}",
            reload_id,
            phase,
            parent.display(),
            error
        ));
        return;
    }

    // Guard against a runaway emitter (e.g. a stuck reload loop) growing a
    // single trace file without bound. Tracing on a RAM-backed test tmpfs can
    // otherwise consume multiple GiB of memory and starve the host. Once a file
    // exceeds the cap, stop appending and warn a single time for that path.
    if let Ok(metadata) = std::fs::metadata(&path)
        && metadata.len() >= MAX_TRACE_FILE_BYTES
    {
        static WARNED: AtomicBool = AtomicBool::new(false);
        if !WARNED.swap(true, Ordering::Relaxed) {
            crate::logging::warn(&format!(
                "reload trace: dropping events for reload_id={} phase={} path={}; file reached {} byte cap (possible stuck reload loop)",
                reload_id,
                phase,
                path.display(),
                MAX_TRACE_FILE_BYTES
            ));
        }
        return;
    }

    fields.insert("schema_version".to_string(), Value::from(1));
    fields.insert(
        "timestamp".to_string(),
        Value::from(horon_agent_time::Timestamp::now().to_rfc3339()),
    );
    fields.insert(
        "timestamp_ms".to_string(),
        Value::from(horon_agent_time::Timestamp::now().timestamp_millis()),
    );
    fields.insert("pid".to_string(), Value::from(std::process::id()));
    fields.insert("reload_id".to_string(), Value::from(reload_id.to_string()));
    fields.insert("phase".to_string(), Value::from(phase.to_string()));

    let line = match serde_json::to_string(&Value::Object(fields)) {
        Ok(line) => line,
        Err(error) => {
            crate::logging::warn(&format!(
                "reload trace: failed to encode event reload_id={} phase={}: {}",
                reload_id, phase, error
            ));
            return;
        }
    };

    match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut file) => {
            if let Err(error) = writeln!(file, "{}", line) {
                crate::logging::warn(&format!(
                    "reload trace: failed to append event reload_id={} phase={} path={}: {}",
                    reload_id,
                    phase,
                    path.display(),
                    error
                ));
            }
        }
        Err(error) => crate::logging::warn(&format!(
            "reload trace: failed to open trace reload_id={} phase={} path={}: {}",
            reload_id,
            phase,
            path.display(),
            error
        )),
    }
}

pub(super) fn record_value(reload_id: &str, phase: &str, fields: Value) {
    let map = match fields {
        Value::Object(map) => map,
        other => {
            let mut map = Map::new();
            map.insert("detail".to_string(), other);
            map
        }
    };
    record(reload_id, phase, map);
}
