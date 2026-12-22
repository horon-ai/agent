//! The runtime commands a session answers without taking its agent.
//!
//! A status view of a running turn must answer while that turn holds the
//! agent lock, so these commands read registries the turn never locks:
//! `observations` reads the notes registry, and `resources` reads the
//! registry of processes the session's tools started
//! ([`crate::session_processes`]). A loop is stopped while its turn runs.

use anyhow::{Result, bail};
use horon_agent_harness_api::{RuntimeCommand, SessionResources, ToolProcessUsage};
use serde_json::Value;

use crate::session_processes::{self, ResourceSnapshot};

#[path = "loop_command.rs"]
pub(super) mod loop_command;

/// The answer to `command` when it is one a session gives without its agent,
/// or `None` for every other command.
pub(super) async fn lock_free(
    command: RuntimeCommand,
    session_id: &str,
    args: &[String],
) -> Option<Result<(Value, String)>> {
    match command {
        RuntimeCommand::Observations => Some(super::session_notes::command(session_id, args)),
        RuntimeCommand::Resources => Some(command_resources(session_id, args).await),
        RuntimeCommand::Irc => Some(super::irc::command::execute(session_id, args).await),
        RuntimeCommand::Language => Some(crate::i18n::command_language(session_id, args)),
        RuntimeCommand::Timezone => Some(crate::timezone::execute_command(session_id, args)),
        RuntimeCommand::Persona => Some(crate::persona_session::command(session_id, args)),
        RuntimeCommand::Loop => Some(loop_command::command(session_id, args)),
        _ => None,
    }
}

/// `resources`: this session's tool processes and their share of the machine.
pub(super) async fn command_resources(session_id: &str, args: &[String]) -> Result<(Value, String)> {
    if !args.is_empty() {
        bail!("This command accepts no arguments");
    }
    let snapshot = if session_processes::has_processes(session_id) {
        let owned_id = session_id.to_owned();
        tokio::task::spawn_blocking(move || session_processes::snapshot(&owned_id)).await?
    } else {
        session_processes::empty_snapshot()
    };
    let resources = reply(snapshot);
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

fn put<W: std::fmt::Write>(out: &mut W, args: std::fmt::Arguments<'_>) {
    _ = out.write_fmt(args);
}

/// The reading as a table a terminal or a log can show.
fn render(resources: &SessionResources) -> String {
    if resources.processes.is_empty() {
        return "No tool process of this session is running.".to_string();
    }
    let mut out = String::with_capacity(128 + resources.processes.len() * 80);
    out.push_str("Tool           CPU     RAM             Processes  Command");
    for usage in &resources.processes {
        out.push('\n');
        let row_start = out.len();
        put(&mut out, format_args!("{:<11} ", usage.kind));
        match usage.cpu_percent {
            Some(value) => put(&mut out, format_args!("{value:>5.1}%  ")),
            None => out.push_str("     ?  "),
        }
        match usage.memory_percent {
            Some(value) => put(&mut out, format_args!("{value:>5.1}% ")),
            None => out.push_str("     ? "),
        }
        let mut mem_buf = ByteBuf::new();
        mem_buf.push(b'(');
        write_human_bytes(&mut mem_buf, usage.memory_bytes);
        mem_buf.push(b')');
        put(
            &mut out,
            format_args!("{:>10}  {:>9}  {}", mem_buf.as_str(), usage.process_count, usage.label),
        );
        out.truncate(row_start + out[row_start..].trim_end().len());
    }
    out.push('\n');
    if let Some(cpus) = resources.cpu_count {
        put(
            &mut out,
            format_args!("\nShares of the whole machine: {cpus} logical processors"),
        );
        if let Some(total) = resources.memory_total_bytes {
            out.push_str(", ");
            write_human_bytes(&mut out, total);
            out.push_str(" memory");
        }
        out.push('.');
    }
    out.truncate(out.trim_end().len());
    out
}

struct ByteBuf {
    bytes: [u8; 32],
    len: usize,
}

impl ByteBuf {
    fn new() -> Self {
        Self { bytes: [0; 32], len: 0 }
    }

    fn push(&mut self, byte: u8) {
        if self.len < self.bytes.len() {
            self.bytes[self.len] = byte;
            self.len += 1;
        }
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

impl std::fmt::Write for ByteBuf {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let rest = &mut self.bytes[self.len..];
        if s.len() > rest.len() {
            return Err(std::fmt::Error);
        }
        rest[..s.len()].copy_from_slice(s.as_bytes());
        self.len += s.len();
        Ok(())
    }
}

/// Bytes in the largest binary unit that keeps the number at or above one.
fn write_human_bytes<W: std::fmt::Write>(out: &mut W, bytes: u64) {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        put(out, format_args!("{bytes} B"));
    } else {
        put(out, format_args!("{value:.1} {}", UNITS[unit]));
    }
}

#[cfg(test)]
mod tests {
    fn lock_free(
        command: horon_agent_harness_api::RuntimeCommand,
        session_id: &str,
        args: &[String],
    ) -> Option<anyhow::Result<(serde_json::Value, String)>> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime")
            .block_on(super::lock_free(command, session_id, args))
    }

    include!("session_resources_tests.rs");
}
