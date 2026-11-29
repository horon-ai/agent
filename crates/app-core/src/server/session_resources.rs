//! The runtime commands a session answers without taking its agent.
//!
//! A status view of a running turn must answer while that turn holds the
//! agent lock, so these commands read registries the turn never locks:
//! `observations` reads the notes registry, and `resources` reads the
//! registry of processes the session's tools started
//! ([`crate::session_processes`]).

use anyhow::{Result, bail};
use horon_agent_harness_api::{RuntimeCommand, SessionResources, ToolProcessUsage};
use serde_json::Value;

use crate::session_processes::{self, ResourceSnapshot};

/// The answer to `command` when it is one a session gives without its agent,
/// or `None` for every other command.
pub(super) fn lock_free(command: RuntimeCommand, session_id: &str, args: &[String]) -> Option<Result<(Value, String)>> {
    match command {
        RuntimeCommand::Observations => Some(super::session_notes::command(session_id, args)),
        RuntimeCommand::Resources => Some(command_resources(session_id, args)),
        _ => None,
    }
}

/// `resources`: this session's tool processes and their share of the machine.
pub(super) fn command_resources(session_id: &str, args: &[String]) -> Result<(Value, String)> {
    if !args.is_empty() {
        bail!("This command accepts no arguments");
    }
    let resources = reply(session_processes::snapshot(session_id));
    let message = render(&resources);
    Ok((serde_json::to_value(&resources)?, message))
}

/// The wire shape of one reading.
fn reply(snapshot: ResourceSnapshot) -> SessionResources {
    SessionResources {
        // `usize` is at most 64 bits on every target this builds for.
        cpu_count: snapshot.cpu_count.map(|cpus| cpus as u64),
        memory_total_bytes: snapshot.memory_total_bytes,
        processes: snapshot
            .processes
            .into_iter()
            .map(|usage| ToolProcessUsage {
                kind: usage.kind.as_str().to_string(),
                label: usage.label,
                pid: usage.pid,
                process_count: usage.process_count,
                cpu_percent: usage.cpu_percent.map(round_tenth),
                memory_bytes: usage.memory_bytes,
                memory_percent: usage.memory_percent.map(round_tenth),
            })
            .collect(),
        unavailable: snapshot.unavailable.into_iter().map(str::to_string).collect(),
    }
}

/// A percentage to one decimal place, which is all a reader can use.
fn round_tenth(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// The reading as a table a terminal or a log can show.
fn render(resources: &SessionResources) -> String {
    if resources.processes.is_empty() {
        return "No tool process of this session is running.".to_string();
    }
    let percent = |value: Option<f64>| value.map_or_else(|| "?".to_string(), |value| format!("{value:.1}%"));
    let row = |kind: &str, cpu: &str, ram: &str, bytes: &str, count: &str, label: &str| {
        format!("{kind:<11} {cpu:>6}  {ram:>6} {bytes:>10}  {count:>9}  {label}")
            .trim_end()
            .to_string()
    };
    let mut out = row("Tool", "CPU", "RAM", "", "Processes", "Command");
    for usage in &resources.processes {
        out.push('\n');
        out.push_str(&row(
            &usage.kind,
            &percent(usage.cpu_percent),
            &percent(usage.memory_percent),
            &format!("({})", human_bytes(usage.memory_bytes)),
            &usage.process_count.to_string(),
            &usage.label,
        ));
    }
    out.push('\n');
    if let Some(cpus) = resources.cpu_count {
        out.push_str(&format!("\nShares of the whole machine: {cpus} logical processors"));
        if let Some(total) = resources.memory_total_bytes {
            out.push_str(&format!(", {} memory", human_bytes(total)));
        }
        out.push('.');
    }
    out.trim_end().to_string()
}

/// Bytes in the largest binary unit that keeps the number at or above one.
fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
#[path = "session_resources_tests.rs"]
mod tests;
