//! What the harness reports about the session it serves, and the reasoning
//! effort the client asks it to store.
//!
//! Kept beside the worker loop rather than inside it for the same reason as the
//! session flows: each request here is one call in, one answer out, and the
//! answer is a structure the client draws instead of a line it prints.

use horon_agent_sdk::{Error, HoronAgentClient, RuntimeCommand, RuntimeInfo, UsageReport};

use super::Incoming;
use crate::statusline::{UsageSnapshot, UsageTotals};

/// One configured MCP server row reported by `/mcp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerRow {
    pub name: String,
    pub transport: String,
    pub enabled: bool,
    /// `connected`, `connecting` or `failed` in this session, when it tried.
    pub connection: Option<String>,
}

/// Capabilities reported by `/mcp probe <server>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpProbeReport {
    pub server: String,
    pub transport: String,
    pub tools: bool,
    pub tool_count: u64,
    pub resources: bool,
    pub prompts: bool,
}

/// Structured `/mcp` command reply so the TUI can localize it cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpReport {
    List {
        servers: Vec<McpServerRow>,
        /// Configuration files that exist and could not be read: path, reason.
        unusable: Vec<(String, String)>,
    },
    Probe(Box<McpProbeReport>),
}

/// Parse `/mcp` structured payload into an [`McpReport`] when present.
fn mcp_report(command: RuntimeCommand, data: &serde_json::Value) -> Option<McpReport> {
    if !matches!(command, RuntimeCommand::Mcp) {
        return None;
    }
    if let Some(servers) = data.get("servers").and_then(serde_json::Value::as_array) {
        let mut rows = Vec::with_capacity(servers.len());
        for entry in servers {
            rows.push(McpServerRow {
                name: entry.get("name")?.as_str()?.to_string(),
                transport: entry.get("transport")?.as_str()?.to_string(),
                enabled: entry.get("enabled")?.as_bool()?,
                connection: entry
                    .get("connection")
                    .and_then(|state| state.as_str())
                    .map(str::to_string),
            });
        }
        // A daemon from before this field was added names no files.
        let unusable = data
            .get("unusable")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|file| {
                Some((
                    file.get("path")?.as_str()?.to_string(),
                    file.get("reason")?.as_str()?.to_string(),
                ))
            })
            .collect();
        return Some(McpReport::List {
            servers: rows,
            unusable,
        });
    }
    let caps = data.get("capabilities")?;
    Some(McpReport::Probe(Box::new(McpProbeReport {
        server: data.get("server")?.as_str()?.to_string(),
        transport: data.get("transport")?.as_str()?.to_string(),
        tools: caps.get("tools")?.as_bool()?,
        tool_count: data.get("tool_count")?.as_u64()?,
        resources: caps.get("resources")?.as_bool()?,
        prompts: caps.get("prompts")?.as_bool()?,
    })))
}

/// Run one harness command and shape its answer for the transcript.
///
/// `/context` keeps its measured panel. A command that repeats its payload as
/// JSON is drawn from that payload, so the terminal shows labels and values
/// instead of a serialization of the answer it already has; one that reported
/// in prose keeps the message it wrote.
pub(super) fn command(
    client: &HoronAgentClient,
    session_id: &str,
    command: RuntimeCommand,
    arguments: Vec<String>,
) -> Result<Option<Incoming>, Error> {
    let output = client.runtime_command(session_id, command, arguments)?;
    if let Some(report) = super::context_report(command, &output.data) {
        return Ok(Some(Incoming::Context(Box::new(report))));
    }
    if let Some(report) = mcp_report(command, &output.data) {
        return Ok(Some(Incoming::Mcp(Box::new(report))));
    }
    Ok(Some(
        match crate::report::Report::from_answer(command, &output.data, &output.message) {
            Some(report) => Incoming::Report(Box::new(report)),
            None => Incoming::Info(output.message),
        },
    ))
}

/// One `resources` reading for the status line.
///
/// A lost connection is the worker's to report like any other. Every other
/// failure, an older daemon that does not know the command included, is an
/// answer of `None`: the status line stops asking instead of printing a warning
/// on every poll.
pub(super) fn resources(client: &HoronAgentClient, session_id: &str) -> Result<Incoming, Error> {
    let processes = match client.runtime_command(session_id, RuntimeCommand::Resources, Vec::new()) {
        Err(error) if super::lost_connection(&error) => return Err(error),
        Err(_) => None,
        // A reply this client cannot read is treated like a refusal: asking
        // again every two seconds would get the same shape back.
        Ok(output) => match serde_json::from_value::<horon_agent_sdk::api::SessionResources>(output.data) {
            Ok(reading) => Some(reading.processes),
            Err(_) => None,
        },
    };
    Ok(Incoming::Resources {
        session_id: session_id.to_owned(),
        processes,
    })
}

pub(super) fn stats(client: &HoronAgentClient, session_id: &str) -> Result<Incoming, Error> {
    let report = client.usage_report(Some(session_id))?;
    Ok(Incoming::Stats(Box::new(report)))
}

/// On-disk location state of the attached session's event log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionFileStatus {
    Remote,
    OnDisk(String),
    NotYetWritten(String),
}

/// Summary row looked up from `list_sessions()` for `/session`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionListingInfo {
    Found {
        title: Option<String>,
        working_dir: Option<String>,
        status: String,
    },
    NotListed,
    Error(String),
}

/// Stored message counts for `/session`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMessageCounts {
    pub user: u64,
    pub assistant: u64,
    pub tool_calls: u64,
    pub total: u64,
}

/// History summary section of `/session`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionMessagesInfo {
    Counts(SessionMessageCounts),
    Error(String),
}

/// Token usage section of `/session`.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionUsageInfo {
    Report(Box<UsageReport>),
    Error(String),
}

/// Structured `/session` report formatted in the active UI language.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfoReport {
    pub session_id: String,
    pub file: SessionFileStatus,
    pub listing: SessionListingInfo,
    pub server: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub serving_model: Option<String>,
    pub effort: Option<String>,
    pub auth_method: Option<String>,
    pub messages: SessionMessagesInfo,
    pub usage: SessionUsageInfo,
}

/// `/session`: who the session is, what runs it, and what it has cost.
///
/// The runtime report is required, because it is what proves the session is
/// still served. The stored record, the history and the usage are each read
/// on their own, and a read the daemon refuses leaves that section saying so
/// rather than failing the whole answer.
///
/// `local` says the harness is this machine's own daemon; only then does the
/// report name the session's file, read from this user's `$HORON_HOME`.
pub(super) fn session_info(client: &HoronAgentClient, session_id: &str, local: bool) -> Result<Incoming, Error> {
    let info = client.get_runtime_info(session_id)?;
    let file = file_status(
        local.then(horon_agent_sdk::user_horon_agent_home).as_deref(),
        session_id,
    );
    let listing = match client.list_sessions() {
        Ok(sessions) => match sessions.iter().find(|session| session.session_id == session_id) {
            Some(session) => SessionListingInfo::Found {
                title: session.title.clone(),
                working_dir: session.working_dir.clone(),
                status: session.status.clone(),
            },
            None => SessionListingInfo::NotListed,
        },
        Err(error) => SessionListingInfo::Error(error.to_string()),
    };
    let messages = match client.get_history(session_id) {
        Ok(history) => {
            let mut user = 0u64;
            let mut assistant = 0u64;
            let mut tool_calls = 0u64;
            for message in &history {
                match message.role.as_str() {
                    "user" => user += 1,
                    "assistant" => assistant += 1,
                    _ => {}
                }
                if message.tool.is_some() {
                    tool_calls += 1;
                }
            }
            let total = u64::try_from(history.len()).unwrap_or(u64::MAX);
            SessionMessagesInfo::Counts(SessionMessageCounts {
                user,
                assistant,
                tool_calls,
                total,
            })
        }
        Err(error) => SessionMessagesInfo::Error(error.to_string()),
    };
    let usage = match client.usage_report(Some(session_id)) {
        Ok(report) => SessionUsageInfo::Report(Box::new(report)),
        Err(error) => SessionUsageInfo::Error(error.to_string()),
    };
    Ok(Incoming::SessionInfo(Box::new(SessionInfoReport {
        session_id: session_id.to_owned(),
        file,
        listing,
        server: info.server,
        provider: info.provider,
        model: info.model,
        serving_model: info.serving_model,
        effort: effort(info.reasoning_effort),
        auth_method: info.auth_method,
        messages,
        usage,
    })))
}

/// On-disk location state of `/session`, resolved from `$HORON_HOME`.
///
/// A session is stored under `<home>/sessions/<id>/events.jsonl`; one written
/// by an older build is the single file `<home>/sessions/<id>.json`. A fresh
/// session is stored only once it holds a message, so a session with neither
/// names the canonical path it will have. `home` is `None` for a harness on
/// another machine, whose paths this client cannot read.
pub(super) fn file_status(home: Option<&std::path::Path>, session_id: &str) -> SessionFileStatus {
    let Some(home) = home else {
        return SessionFileStatus::Remote;
    };
    let sessions = home.join("sessions");
    let canonical = sessions.join(session_id).join("events.jsonl");
    if canonical.is_file() {
        return SessionFileStatus::OnDisk(canonical.display().to_string());
    }
    let single_file = sessions.join(format!("{session_id}.json"));
    if single_file.is_file() {
        return SessionFileStatus::OnDisk(single_file.display().to_string());
    }
    SessionFileStatus::NotYetWritten(canonical.display().to_string())
}

/// The effort a report names, trimmed, with a blank one read as unknown.
///
/// A provider that does not expose an effort answers with an empty string
/// rather than naming a level, and drawing that would leave an empty part in
/// the status line.
pub(super) fn effort(reported: Option<String>) -> Option<String> {
    reported
        .map(|effort| effort.trim().to_string())
        .filter(|effort| !effort.is_empty())
}

/// The model and the effort of a session, for a client that has just moved to
/// it.
///
/// A report the daemon refuses leaves both unknown rather than failing a move
/// that already happened: the identity event that follows an attach or a create
/// carries the same two fields, and the status line fills in from it.
pub(super) fn identity(client: &HoronAgentClient, session_id: &str) -> (Option<String>, Option<String>) {
    let Ok(info) = client.get_runtime_info(session_id) else {
        return (None, None);
    };
    (info.model, effort(info.reasoning_effort))
}

/// The spending the runtime reported for a session, for the status line.
///
/// A harness without the `usage_report` capability is not asked: the request
/// would come back as a structured `unsupported` error, and a segment nobody
/// can fill would print a warning on every session change instead of drawing
/// nothing. A daemon that does answer but names no figure leaves the matching
/// field unknown, so the segment hides rather than printing a zero.
///
/// `busy` is set when a turn held the session, so its window stayed unknown.
pub(super) fn usage(client: &HoronAgentClient, session_id: &str, busy: &mut bool) -> Option<UsageSnapshot> {
    if !client.supports("usage_report") {
        return None;
    }
    let Ok(report) = client.usage_report(Some(session_id)) else {
        // A report this client cannot read says nothing about the session; the
        // status line keeps whatever it knew rather than clearing a value the
        // runtime did report a moment ago.
        return None;
    };
    let mut snapshot = snapshot(&report);
    // A freshly created session never saw a model change, which is what
    // carries the window into the report, so the share would stay hidden. The
    // session's own runtime info names the window the serving route has.
    if snapshot.context_window.is_none() {
        match client.runtime_command(session_id, RuntimeCommand::Info, Vec::new()) {
            Ok(info) => {
                snapshot.context_window = info.data["context_window"].as_u64().filter(|window| *window > 0);
            }
            Err(error) => *busy = super::upkeep::is_busy(&error),
        }
    }
    Some(snapshot)
}

/// The snapshot one report carries, narrowed to what the status line draws.
///
/// `estimated_cost` is `None` on every build without a price table, and the
/// segment then hides: the report never guesses a price.
pub(super) fn snapshot(report: &UsageReport) -> UsageSnapshot {
    UsageSnapshot {
        totals: known(&report.totals),
        context_window: report.context_window,
        cost: report.estimated_cost,
    }
}

/// The token sums that were actually recorded.
///
/// `None` when the runtime recorded no metric at all, which is what a session
/// whose first request has not finished sends: an all-`None` struct would be
/// indistinguishable from "nothing spent" once a segment formatted it.
fn known(totals: &horon_agent_sdk::api::UsageTotals) -> Option<UsageTotals> {
    let sums = UsageTotals {
        input: totals.input,
        output: totals.output,
        cache_read: totals.cache_read_input,
        cache_creation: totals.cache_creation_input,
    };
    sums.is_known().then_some(sums)
}

/// The report the client draws, for the session the worker follows.
pub(super) fn read(client: &HoronAgentClient, session_id: &str) -> Result<Option<Incoming>, Error> {
    let info = client.get_runtime_info(session_id)?;
    Ok(reported(info, session_id, None))
}

/// Store one level and report the state the harness answers with.
///
/// The answer travels with the level that was asked for, so the client can say
/// the level was set only after the harness took it: a refusal never reaches
/// this function's `Ok`.
pub(super) fn set(client: &HoronAgentClient, session_id: &str, level: &str) -> Result<Option<Incoming>, Error> {
    client.set_reasoning_effort(session_id, level)?;
    // The level is stored once this request succeeds. A report the daemon then
    // refuses costs the fresh provider and model, not the confirmation: the
    // client would otherwise report a refusal for a change the harness took.
    let Ok(info) = client.get_runtime_info(session_id) else {
        return Ok(confirmed(level));
    };
    Ok(reported(info, session_id, Some(level)))
}

/// The answer for a level the harness stored, with nothing else known.
fn confirmed(level: &str) -> Option<Incoming> {
    Some(Incoming::RuntimeInfo {
        provider: None,
        model: None,
        effort: Some(level.to_string()),
        level: Some(level.to_string()),
    })
}

/// Turn one runtime report into the answer the client draws.
///
/// A report that names another session is dropped: the daemon rewrites a typed
/// prefix, and an answer that describes a conversation the worker has left
/// would put one session's model beside another's transcript.
pub(super) fn reported(info: RuntimeInfo, followed: &str, level: Option<&str>) -> Option<Incoming> {
    if info.session_id != followed {
        return None;
    }
    let effort = effort(info.reasoning_effort).or_else(|| level.map(str::to_string));
    Some(Incoming::RuntimeInfo {
        provider: info.provider,
        model: info.model,
        effort,
        level: level.map(str::to_string),
    })
}

/// The models a `refresh_model_list` reply lists, in its order.
///
/// The daemon answers the refresh with the catalog it rebuilt as
/// `data.models`; a reply without one (an older daemon) lists none.
pub(super) fn refreshed_models(data: &serde_json::Value) -> Vec<String> {
    data["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mcp_report_reads_connection_states_and_keeps_older_daemon_payloads_working() {
        let payload = json!({
            "servers": [
                {"name": "legacy", "transport": "stdio", "enabled": true},
                {"name": "waiting", "transport": "stdio", "enabled": true, "connection": null},
                {"name": "up", "transport": "http", "enabled": true, "connection": "connected"},
                {"name": "booting", "transport": "stdio", "enabled": true, "connection": "connecting"},
                {"name": "down", "transport": "stdio", "enabled": true, "connection": "failed"},
            ]
        });
        let McpReport::List { servers, unusable } = mcp_report(RuntimeCommand::Mcp, &payload).expect("list report")
        else {
            panic!("expected McpReport::List");
        };
        assert!(unusable.is_empty());
        let states: Vec<(&str, Option<&str>)> = servers
            .iter()
            .map(|row| (row.name.as_str(), row.connection.as_deref()))
            .collect();
        assert_eq!(
            states,
            vec![
                ("legacy", None),
                ("waiting", None),
                ("up", Some("connected")),
                ("booting", Some("connecting")),
                ("down", Some("failed")),
            ]
        );
    }
}
