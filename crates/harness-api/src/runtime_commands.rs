//! Runtime-backed commands, shared by all non-terminal clients.
//!
//! Installed packages add `/id:command` slash commands. They travel through
//! this same enum rather than a request of their own: a client discovers them
//! with `PackageCommands` and runs one with `PackageCommand`, so an older
//! client that knows neither keeps its existing surface and an older server
//! answers the unknown variant with an error instead of dropping the frame.
use serde::{Deserialize, Serialize};

/// Commands executed by the attached runtime, never submitted as an agent prompt.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeCommand {
    Skills,
    Context,
    Info,
    Memory,
    Swarm,
    Agents,
    #[serde(rename = "modelpreset")]
    ModelPreset,
    SubagentModel,
    Trim,
    Autoreview,
    Autojudge,
    Transport,
    Fast,
    Overnight,
    Productivity,
    Initiatives,
    RefreshModelList,
    Continue,
    ResumeAll,
    Remote,
    ServerReload,
    Review,
    Judge,
    Subagent,
    Auth,
    Logout,
    Plan,
    /// Bounded notes about this session's visible work and lifecycle hooks.
    ///
    /// The reply is the observation view for the session that asked, never
    /// another session's, and it is a client report: nothing in it is added to
    /// the conversation or sent to the model.
    Observations,
    Goal,
    Advisor,
    Dirs,
    Mcp,
    /// List the slash commands the installed packages supply for this session.
    ///
    /// The reply's `data` is a [`PackageCommandList`]. The entries belong to the
    /// package generation the session currently observes, so a listing and an
    /// invocation name the same generation.
    PackageCommands,
    /// Run one package command.
    ///
    /// `args` carries `[package_id, command, …argument words]`. The reply's
    /// `data` is a [`PackageCommandOutcome`]: a template answers with the text
    /// a client submits as a user message, an executable command with the
    /// value its child returned after the tool policy allowed the call.
    PackageCommand,
    /// The processes this session's tools started, and the share of the
    /// machine each one uses.
    ///
    /// The reply's `data` is a [`SessionResources`]. It is answered without
    /// waiting for the session's turn, so a client can read it while a tool is
    /// running, which is when it matters.
    Resources,
    /// Inspect or manage IRC peers and external cross-session permissions.
    ///
    /// Answered lock-free without waiting for an active turn so operators can
    /// inspect peers or grant/revoke external IRC access at any time.
    Irc,
    /// Inspect or change the UI and agent response language (`en`, `ko`, `jp`, `zh`, `es`).
    ///
    /// Answered lock-free so language changes take effect immediately from the
    /// next turn without waiting for an active turn to finish.
    Language,
    /// Inspect or change the IANA timezone (`auto` or e.g. `Asia/Seoul`).
    ///
    /// Answered lock-free so timezone changes take effect immediately from the
    /// next turn without waiting for an active turn to finish.
    Timezone,
    /// List and manage the named subagent roles and their model and effort.
    ///
    /// `args` is `[list | show <name> | set <name|all> model|effort <value> |
    /// create <name> <description…> | edit <name> <field> <value…> |
    /// rename <old> <new> | delete <name> | reset <name>]`. The reply's `data`
    /// is `{defaults, subagents}` for a listing and one entry
    /// (`name`, `source`, `path`, `builtin`, `description`, `tools`, `model`,
    /// `model_from`, `effort`, `effort_from`, and `prompt` for `show`) after a
    /// change to a single role. Changes are written to the user scope and reach
    /// the session's role roster for its next request.
    Subagents,
    /// Inspect, switch or edit personas: the agent's name and voice.
    ///
    /// Answered lock-free; a switch or an edit reaches a session's prompt at
    /// its next turn start, so a running turn keeps its cached prefix.
    Persona,
    /// Repeat a prompt in this session until a limit or until it is stopped.
    ///
    /// `args` is `[every?, xN?, prompt words…]` to start one, `[]` to list them
    /// and `["stop", id?]` to stop one or all. The reply's `data.loops` holds
    /// `id`, `prompt`, `next`, `every_secs`, `until` and `runs_left` of each.
    /// Answered lock-free, so a loop can be stopped while its turn runs.
    Loop,
}

impl RuntimeCommand {
    /// Every command a client lists by name, in declaration order. The package
    /// commands are left out: they carry an installed package's own names.
    pub const LISTED: &[Self] = &[
        Self::Skills,
        Self::Context,
        Self::Info,
        Self::Memory,
        Self::Swarm,
        Self::Agents,
        Self::ModelPreset,
        Self::SubagentModel,
        Self::Trim,
        Self::Autoreview,
        Self::Autojudge,
        Self::Transport,
        Self::Fast,
        Self::Overnight,
        Self::Productivity,
        Self::Initiatives,
        Self::RefreshModelList,
        Self::Continue,
        Self::ResumeAll,
        Self::Remote,
        Self::ServerReload,
        Self::Review,
        Self::Judge,
        Self::Subagent,
        Self::Auth,
        Self::Logout,
        Self::Plan,
        Self::Observations,
        Self::Goal,
        Self::Advisor,
        Self::Dirs,
        Self::Mcp,
        Self::Resources,
        Self::Irc,
        Self::Language,
        Self::Timezone,
        Self::Subagents,
        Self::Persona,
        Self::Loop,
    ];

    /// The words typed after this command.
    ///
    /// `/loop` and `/overnight` end in a text for the model, which the harness puts
    /// together again with single spaces. Line breaks and wider gaps stay in front
    /// of the word they precede, so that a list or code in it keeps its lines.
    pub fn split_arguments(self, text: &str) -> Vec<String> {
        let mut words: Vec<String> = Vec::new();
        let mut rest = text.trim();
        let has_text = matches!(self, Self::Loop | Self::Overnight);
        while !rest.is_empty() {
            let start = rest.len() - rest.trim_start().len();
            let end = rest[start..]
                .find(char::is_whitespace)
                .map_or(rest.len(), |at| start + at);
            // The harness adds one space itself.
            let gap = if has_text {
                usize::from(rest.starts_with(' '))
            } else {
                start
            };
            words.push(rest[gap..end].to_string());
            rest = &rest[end..];
        }
        words
    }
}

/// How one package command runs.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PackageCommandKind {
    /// A Markdown resource that expands into a user message.
    Template,
    /// A command the package's executable answers over the wire.
    Executable,
}

/// One slash command an installed package supplies.
///
/// `name` is what a user types after the slash, `<package id>:<command>`. The
/// other fields say where it came from and how it runs, so a client can list it
/// without reading the package area.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PackageCommandInfo {
    /// The typed name, without the leading slash.
    pub name: String,
    /// The package that declares it.
    pub package_id: String,
    /// The declared command name, the part after the colon.
    pub command: String,
    pub kind: PackageCommandKind,
    /// One line saying what the command does.
    pub description: String,
    /// The argument hint the resource declares, when it declares one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<String>,
}

/// The reply to [`RuntimeCommand::PackageCommands`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct PackageCommandList {
    /// The package catalog generation the entries were read at. Zero when the
    /// session observes no package at all.
    pub generation: u64,
    /// Sorted by name.
    #[serde(default)]
    pub commands: Vec<PackageCommandInfo>,
}

/// The reply to [`RuntimeCommand::PackageCommand`].
///
/// Exactly one of `text` and `output` is set: a template expands to the message
/// a client sends, and an executable command answers with what its child
/// returned. `data` keeps the child's value unrendered for a client that wants
/// the structure.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PackageCommandOutcome {
    /// The typed name, without the leading colon.
    pub name: String,
    pub package_id: String,
    pub command: String,
    pub kind: PackageCommandKind,
    /// The expanded template, for [`PackageCommandKind::Template`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// The rendered child answer, for [`PackageCommandKind::Executable`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// The child's value as it arrived, for a client that wants the structure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

/// One process a tool of this session started, with its descendants.
///
/// `kind` names the tool that started it: `bash` for a command the bash tool
/// waits on, `background` for one it handed to the background manager, `eval`
/// for the Python kernel, `mcp` for an MCP server this session owns alone, and
/// `monitor` for a watched command. A client must accept a kind it does not
/// know, because a later runtime may count another tool.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolProcessUsage {
    pub kind: String,
    /// What the process runs, shortened for a list: a command line, a server
    /// name, or a fixed label such as `python kernel`.
    pub label: String,
    /// The process the tool started; its descendants are counted with it.
    pub pid: u32,
    /// Processes counted: the root plus every live descendant.
    pub process_count: u32,
    /// CPU used since the previous reading, as a percentage of every logical
    /// processor on the machine together (100 means all of them busy). `None`
    /// when the machine's processor count is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<f64>,
    /// Resident memory of the tree, in bytes.
    pub memory_bytes: u64,
    /// `memory_bytes` as a percentage of installed memory, `None` when the
    /// installed amount is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_percent: Option<f64>,
}

/// The reply to [`RuntimeCommand::Resources`].
///
/// Only processes this session's tools started are listed. The daemon itself
/// and processes shared between sessions (a pooled MCP server, a language
/// server) are not, because no one session owns them.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct SessionResources {
    /// Logical processors the CPU share is measured against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_count: Option<u64>,
    /// Installed memory the memory share is measured against, in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_total_bytes: Option<u64>,
    /// Highest CPU share first.
    #[serde(default)]
    pub processes: Vec<ToolProcessUsage>,
    /// What this host could not measure, by name: `process_table` when it has
    /// no process table to read, `cpu_count` or `memory_total` when the
    /// capacity a share needs is unknown. Empty when everything was measured.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unavailable: Vec<String>,
}

/// Structured runtime data plus a human-readable rendering. Data is command
/// specific and additive. Clients must ignore unknown fields.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RuntimeCommandOutput {
    pub session_id: String,
    pub command: RuntimeCommand,
    pub data: serde_json::Value,
    pub message: String,
}
