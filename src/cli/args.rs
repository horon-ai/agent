use clap::{Parser, Subcommand, ValueEnum};

use super::provider_init::ProviderChoice;

mod api_credentials;
pub(crate) use api_credentials::{ApiCredentialsAction, ApiCredentialsArgs};
mod approval_grants;
pub(crate) use approval_grants::{GrantsAction, GrantsArgs, PermissionsArgs, PermissionsCommand};
mod mcp;
mod session_move;
#[allow(unused_imports)]
pub(crate) use mcp::McpCommand;
pub(crate) use session_move::SessionMoveArgs;
mod model_filter;
pub(crate) use model_filter::ModelListFilter;
mod packages;
pub(crate) use packages::PackageCommand;
mod worktree_options;
pub(crate) use worktree_options::{MoveToWorktreeArgs, RemoveWorktreeArgs, WorktreesArgs};
mod anonymize_options;
pub(crate) use anonymize_options::AnonymizeArgs;
mod provider;
pub(crate) use provider::ProviderCommand;
mod provider_args;
pub(crate) use provider_args::ProviderAuthArg;
mod import_options;
pub(crate) use import_options::ImportTranscriptArgs;
mod skills;
pub(crate) use skills::SkillsCommand;
mod run_options;
mod session_cache;
pub(crate) use run_options::RunModelOverrides;
mod agents;
pub(crate) use agents::{AgentsArgs, AgentsCommand};
mod images;
pub(crate) use images::ImagesArgs;
mod volume;
pub(crate) use session_cache::CacheArgs;
pub(crate) use volume::{VolumeCommand, VolumeKeyCommand};

impl Command {
    /// A plain `run` of `message`, as if typed on the command line with no other flags.
    pub(crate) fn one_shot(message: String) -> Self {
        Self::Run {
            json: false,
            ndjson: false,
            no_pty: false,
            no_session: false,
            warn_cost: None,
            max_cost: None,
            max_time: None,
            wait_async: false,
            system_template: None,
            print_thoughts: false,
            model_overrides: RunModelOverrides::default(),
            message,
        }
    }
}

const JSON_HELP: &str = "Print JSON instead of text";
const SESSION_HELP: &str = "Session ID, memorable short name (e.g. fox) or whole title";

#[derive(Parser, Debug)]
#[command(name = "horon-agent", bin_name = "horon-agent")]
#[command(version = horon_agent_build_meta::version(), next_help_heading = "Options for every command")]
#[command(about = "horon-agent: A headless coding agent for OpenAI-compatible model endpoints")]
pub(crate) struct Args {
    /// Provider profile to use: `auto` (follow [provider] default_provider or --provider-profile), `openai-compatible`, or a [providers.<name>] profile id from config.toml.
    #[arg(short, long, default_value = "auto", global = true, value_parser = super::provider_init::parse_provider_choice)]
    pub(crate) provider: ProviderChoice,
    /// Working directory for the local client process
    #[arg(short = 'C', long, global = true)]
    pub(crate) cwd: Option<String>,
    /// Working directory to send to a remote server when using --socket
    #[arg(long, global = true)]
    pub(crate) remote_working_dir: Option<String>,
    /// Extra workspace directory for the session, repeatable. Each path is
    /// resolved and must be an existing directory; the session lists it in its
    /// context, and the directory is never modified or granted wholesale.
    #[arg(
        long = "add-dir",
        global = true,
        value_name = "PATH",
        action = clap::ArgAction::Append,
        conflicts_with = "ssh"
    )]
    pub(crate) add_dir: Vec<String>,
    /// Remote SSH attach; unavailable in this headless build, so it fails with an explanation
    #[arg(long, global = true, conflicts_with = "socket", value_name = "HOST")]
    pub(crate) ssh: Option<String>,
    /// Remote HoronAgent executable name or literal path (requires --ssh)
    #[arg(long, global = true, requires = "ssh", value_name = "PATH")]
    pub(crate) ssh_binary: Option<String>,
    /// Remote daemon socket override, for isolated servers (requires --ssh)
    #[arg(long, global = true, requires = "ssh", value_name = "PATH")]
    pub(crate) ssh_server_socket: Option<String>,

    /// Skip the automatic update check
    #[arg(long, global = true)]
    pub(crate) no_update: bool,

    /// Auto-update when new version is available (default: true for release builds)
    #[arg(long, global = true, default_value = "true")]
    pub(crate) auto_update: bool,

    /// Log tool inputs/outputs and token usage to stderr
    #[arg(long, global = true)]
    pub(crate) trace: bool,

    /// Suppress non-error CLI/status output for scripting and wrappers
    #[arg(long, global = true)]
    pub(crate) quiet: bool,

    /// Resume a session by ID, or list sessions if no ID provided
    #[arg(long, global = true, num_args = 0..=1, default_missing_value = "")]
    pub(crate) resume: Option<String>,

    /// Continue the most recently active saved session in the working directory
    #[arg(long = "continue", global = true, conflicts_with_all = ["resume", "ssh"])]
    pub(crate) continue_latest: bool,

    /// Attach an objective to a new session before its first turn.
    #[arg(long, global = true, requires = "goal_budget", conflicts_with_all = ["resume", "continue_latest", "ssh"])]
    pub(crate) goal: Option<String>,

    /// Token ceiling for the new session goal.
    #[arg(long, global = true, requires = "goal", value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) goal_budget: Option<u64>,

    /// Start the new session in read-only plan mode (needs `[tools] plan_mode = true`).
    #[arg(long, global = true, conflicts_with_all = ["resume", "continue_latest", "ssh"])]
    pub(crate) plan: bool,

    /// Deprecated: accepted so older clients keep working, and ignored.
    #[arg(long, global = true, hide = true)]
    #[allow(dead_code)]
    pub(crate) no_selfdev: bool,

    /// Custom socket path for server/client communication.
    ///
    /// Clients dial this path instead of the shared daemon socket. A headless
    /// `run` hosts its agent in-process, so nothing binds the path until a
    /// tool needs a server (today: `swarm`); the first such tool starts a
    /// temporary server here that exits with the run, leaving no daemon behind on a one-off socket.
    #[arg(long, global = true)]
    pub(crate) socket: Option<String>,

    /// Isolated local profile: separate config, sessions, credentials and daemon sockets.
    #[arg(long = "isolated-profile", global = true, value_name = "NAME", conflicts_with_all = ["socket", "ssh"])]
    pub(crate) isolated_profile: Option<String>,

    /// Print the active profile, its paths and a shell alias example, then exit.
    #[arg(long, global = true)]
    pub(crate) show_profile: bool,

    /// Model to use (e.g., claude-opus-4-6, gpt-5.5)
    #[arg(short, long, global = true)]
    pub(crate) model: Option<String>,

    /// Named provider profile from [providers.<name>] in config.toml.
    /// Implies --provider openai-compatible for a profile of any type.
    #[arg(long, global = true)]
    pub(crate) provider_profile: Option<String>,

    /// Tool profile to expose to the model: core (headless default), full, acp, minimal/lite, or none.
    #[arg(long, global = true, value_parser = crate::config::parse_tool_profile)]
    pub(crate) tool_profile: Option<String>,

    /// UI and agent response language: auto (detect OS locale; fallback en) or en, ko, jp, zh, es (aliases: ja -> jp, cn -> zh).
    #[arg(long, global = true, value_name = "LANG", value_parser = crate::config::LanguageSetting::parse_strict)]
    pub(crate) language: Option<crate::config::LanguageSetting>,

    /// IANA timezone: auto (detect host OS timezone; fallback UTC) or e.g. Asia/Seoul, America/New_York, UTC.
    #[arg(
        long,
        visible_alias = "tz",
        global = true,
        value_name = "TZ",
        value_parser = crate::config::TimezoneSetting::parse_strict
    )]
    pub(crate) timezone: Option<crate::config::TimezoneSetting>,

    #[command(flatten)]
    pub(crate) launch: super::launch_overrides::LaunchOverrideArgs,

    /// Run mode for a bare launch. `rpc` speaks the stdio JSONL protocol on
    /// stdin and stdout; every other value runs the normal client.
    #[arg(long, global = true, value_name = "MODE")]
    pub(crate) mode: Option<String>,

    /// Comma-separated explicit allow-list of tools to expose, e.g. bash,read,write,apply_patch. Use '*' or 'all' for the unrestricted full toolset.
    #[arg(long, global = true)]
    pub(crate) tools: Option<String>,

    /// Comma-separated list of tools to hide after applying the selected profile.
    #[arg(long, global = true)]
    pub(crate) disabled_tools: Option<String>,

    /// Hide all built-in tools unless --tools or [tools].enabled opts tools back in.
    #[arg(long, global = true)]
    pub(crate) disable_base_tools: bool,

    /// Trust this workspace's project-local MCP config for this launch and record the
    /// decision. Without it, an untrusted workspace's project-local config is skipped.
    #[arg(long, global = true)]
    pub(crate) trust_workspace: bool,

    /// MCP tool exposure mode: auto, eager, or deferred.
    #[arg(long, global = true, value_parser = ["auto", "eager", "deferred"])]
    pub(crate) mcp_tools: Option<String>,

    /// Token estimate at which --mcp-tools=auto switches to deferred exposure.
    #[arg(long, global = true, value_name = "TOKENS")]
    pub(crate) mcp_tools_token_threshold: Option<usize>,

    #[command(subcommand)]
    pub(crate) command: Option<Command>,
}

impl Args {
    /// Turn `--mode rpc` into the `rpc` subcommand.
    ///
    /// A host that launches the binary directly passes the mode rather than a
    /// subcommand, so the flag form has to reach the same code. An explicit subcommand wins when both are present.
    pub(crate) fn promote_rpc_mode(&mut self) {
        if self.command.is_none() && self.mode.as_deref() == Some("rpc") {
            self.command = Some(Command::Rpc { session_dir: None });
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum CompletionShell {
    Bash,
    Zsh,
    Fish,
}

#[derive(Subcommand, Debug)]
pub(crate) enum Command {
    /// Print shell completions for horon
    Completions { shell: CompletionShell },

    /// Validate stream rules and optionally preview one assistant-text sample
    #[command(name = "stream-rules")]
    StreamRules {
        /// Assistant text to check, or '-' to read UTF-8 text from stdin
        #[arg(value_name = "TEXT")]
        sample: Option<String>,
    },

    /// Summarize a text file (or '-' for stdin) to stdout and list what was left out on stderr
    #[command(name = "compact-text")]
    CompactText {
        /// UTF-8 text file to read, or '-' for stdin; the source is never modified
        #[arg(value_name = "FILE")]
        source: String,

        /// Bound the summary length in tokens
        #[arg(long, value_name = "TOKENS")]
        max_tokens: Option<u32>,
    },

    /// List configured MCP servers or manage remote-server OAuth credentials
    Mcp {
        #[command(subcommand)]
        action: McpCommand,
    },

    /// Install and manage extension and plugin packages
    Package {
        #[command(subcommand)]
        action: PackageCommand,
    },

    /// Start the agent server (background daemon)
    Serve {
        /// Internal: mark this server as temporary so it can self-clean when its owner exits.
        #[arg(long, hide = true)]
        temporary_server: bool,

        /// Internal: owning process pid for a temporary server.
        #[arg(long, hide = true)]
        owner_pid: Option<u32>,

        /// Internal: idle shutdown timeout in seconds for a temporary server.
        #[arg(long, hide = true)]
        temp_idle_timeout_secs: Option<u64>,

        /// Stable display name for this server in connected clients and session pickers.
        ///
        /// Useful for long-lived remote runtimes, e.g. `fabian`, `john`, or
        /// `mount-cloud-fabian`. Unsafe characters are normalized before use.
        #[arg(long)]
        server_name: Option<String>,
    },

    /// Run as an Agent Client Protocol (ACP) adapter backed by the HoronAgent daemon
    Acp,

    /// Run as a stdio JSONL RPC adapter backed by the HoronAgent daemon
    Rpc {
        /// Directory the host expects session files in. Accepted for
        /// compatibility and ignored: sessions live under the Horon home.
        #[arg(long, value_name = "DIR")]
        session_dir: Option<String>,
    },

    /// Manage the background server daemon (e.g. `horon-agent server stop`).
    Server {
        #[command(subcommand)]
        action: ServerCommand,
    },

    /// Run a single message and exit
    Run {
        /// Emit a machine-readable JSON result instead of streaming text
        #[arg(long, conflicts_with = "ndjson")]
        json: bool,

        /// Emit newline-delimited JSON events while the response streams
        #[arg(long, conflicts_with = "json")]
        ndjson: bool,

        /// Run shell tools without a pseudo-terminal for this invocation
        #[arg(long)]
        no_pty: bool,

        /// Keep this run in memory only: no session, journal or resume hint is written
        #[arg(long)]
        no_session: bool,

        /// Warn once on stderr when the estimated spend of this run reaches this many US dollars
        #[arg(long, value_name = "USD", value_parser = super::commands::parse_run_cost)]
        warn_cost: Option<f64>,

        /// Send no new model request once the estimated spend of this run reaches this many US dollars
        #[arg(long, value_name = "USD", value_parser = super::commands::parse_run_cost)]
        max_cost: Option<f64>,

        /// Cancel the run after this many seconds (fractions are accepted)
        #[arg(long, value_name = "SECONDS", value_parser = super::commands::parse_run_duration)]
        max_time: Option<std::time::Duration>,

        /// Wait for background jobs started by this invocation before exiting
        #[arg(long)]
        wait_async: bool,

        /// Render this template once as the system prompt. Variables: {{cwd}}, {{date}}, {{model}}
        #[arg(long, value_name = "FILE", conflicts_with = "system_prompt")]
        system_template: Option<std::path::PathBuf>,

        /// Print provider-supplied visible reasoning to stderr under a label
        /// (text mode only; the answer stays on stdout)
        #[arg(long, conflicts_with_all = ["json", "ndjson"])]
        print_thoughts: bool,

        #[command(flatten)]
        model_overrides: RunModelOverrides,

        /// The message to send
        message: String,
    },
    /// Run in simple REPL mode (no TUI)
    Repl,

    /// Update horon-agent to the latest version
    Update,

    /// Verify and install a complete downloaded release from a local assets directory
    ///
    /// Installers download the release assets themselves, then hand this command
    /// the directory so verification, staging, and channel activation happen
    /// inside the release executable's own update path.
    InstallRelease {
        /// Directory holding the release assets: the agent archive and SHA256SUMS
        #[arg(long, value_name = "DIR")]
        assets: std::path::PathBuf,

        /// Agent release version the assets belong to, e.g. 0.1.0
        #[arg(long, value_name = "VERSION")]
        agent_version: String,

        /// Install this locally compiled executable instead of the published agent asset
        #[arg(long, value_name = "PATH")]
        source_binary: Option<std::path::PathBuf>,
    },

    /// Check what Horon needs on this machine and install the missing packages
    ///
    /// Reports the interactive client, a model provider, git, Python 3.10+ for
    /// `eval`, the Linux clipboard reader, and language servers for `lsp`.
    /// Missing system packages are installed with the platform package manager
    /// (Homebrew, apt-get, dnf, pacman, zypper, apk, pkg, winget or Scoop)
    /// after one confirmation. The installers run it after a first interactive
    /// install; `HORON_NO_SETUP=1` stops that.
    Setup {
        /// Report only and install nothing; exit 1 when a required item is missing
        #[arg(long, conflicts_with = "yes")]
        check: bool,

        /// Install the missing packages without asking
        #[arg(long)]
        yes: bool,

        /// Also install language servers for the `lsp` tool
        #[arg(long)]
        lsp: bool,

        /// Emit the report as JSON and install nothing
        #[arg(long, conflicts_with = "yes")]
        json: bool,
    },

    /// Show build/version information in human or JSON form
    Version {
        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },

    /// Show a version's release notes without updating (read-only)
    Changelog {
        /// Release version such as 0.1.5 (default: the running release)
        #[arg(value_name = "VERSION")]
        version: Option<String>,

        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },
    /// List a session's generated images, or copy one (read-only)
    Images(ImagesArgs),

    /// Show usage limits for connected providers
    Usage {
        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },

    /// Report stored local token usage by UTC date, provider and model
    Stats {
        /// First UTC day to include (YYYY-MM-DD)
        #[arg(long)]
        from: Option<String>,

        /// Last UTC day to include (YYYY-MM-DD)
        #[arg(long)]
        through: Option<String>,

        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },

    /// Run one read-only built-in (read, agentgrep, web_search) without a model or session
    Preview {
        /// Built-in to run (`websearch` is accepted as the old name of `web_search`)
        #[arg(value_parser = ["read", "agentgrep", "web_search", "websearch"])]
        tool: String,

        /// Tool input as a JSON object, e.g. '{"file_path":"README.md","limit":20}'
        input: String,

        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },

    /// List language-server diagnostics before any edit, or hand chosen ones to a normal run
    Diagnostics {
        /// Files to check, relative to the working directory
        #[arg(required = true, num_args = 1..)]
        files: Vec<String>,

        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,

        /// Diagnostic numbers from the listing to delegate, e.g. 1,3
        #[arg(long, value_delimiter = ',', requires = "delegate")]
        select: Vec<usize>,

        /// Fix the selected diagnostics in a normal run, under its usual approvals and isolation
        #[arg(long, requires = "select")]
        delegate: bool,
    },

    /// Inspect or update the effective configuration
    Config {
        #[command(subcommand)]
        command: super::commands::ConfigCommand,
    },

    /// Manage personas: the agent's name and voice
    Persona {
        #[command(subcommand)]
        command: super::commands::PersonaCommand,
    },

    /// Inspect and settle durable pending inputs
    RuntimeState(RuntimeStateCommand),

    /// Debug socket CLI - interact with a running server started with `[display] debug_socket = true`
    Debug {
        /// Debug command to run (list, start, sessions, create_session, message, tool, state, history, etc.)
        #[arg(default_value = "help")]
        command: String,

        /// Optional argument for the command
        #[arg(default_value = "")]
        arg: String,

        /// Target a specific session by ID
        #[arg(short = 'S', long)]
        session: Option<String>,

        /// Connect to specific server socket path
        #[arg(short = 's', long)]
        socket: Option<String>,

        /// Wait for response to complete (for message command)
        #[arg(short, long)]
        wait: bool,
    },

    /// Provider discovery and selection helpers
    #[command(subcommand)]
    Provider(ProviderCommand),

    /// List skills with their provenance, or install one from an approved source
    #[command(subcommand)]
    Skills(SkillsCommand),

    /// Memory management commands
    #[command(subcommand)]
    Memory(MemoryCommand),

    /// Back up, restore and delete this user's volume
    #[command(subcommand)]
    Volume(VolumeCommand),

    /// Session management commands
    #[command(subcommand, alias = "sessions")]
    Session(SessionCommand),

    /// Ambient mode management
    #[command(subcommand)]
    Ambient(AmbientCommand),

    /// SSH session migration commands
    #[command(subcommand)]
    Cloud(CloudCommand),

    /// Generate a pairing code for iOS/web client
    Pair {
        /// List paired devices instead of generating a code
        #[arg(long)]
        list: bool,

        /// Revoke a paired device by name or ID
        #[arg(long)]
        revoke: Option<String>,
    },

    /// List the permission requests that wait for an answer, or answer one
    Permissions(PermissionsArgs),

    /// Record a human verdict for an unattended run that stopped waiting on a person
    Approvals {
        #[command(subcommand)]
        action: ApprovalsCommand,
    },

    /// Inspect and manage named agent definitions without starting a session
    Agents(AgentsArgs),

    /// Estimate tokens in UTF-8 text without contacting a model provider
    #[command(alias = "toks")]
    Tokens {
        /// Inline UTF-8 text, or '-' to read stdin (also the default)
        #[arg(conflicts_with = "file", value_name = "TEXT")]
        text: Option<String>,
        /// Read UTF-8 text from a local file
        #[arg(long, value_name = "PATH")]
        file: Option<std::path::PathBuf>,
    },

    /// Model management commands
    #[command(subcommand)]
    Model(ModelCommand),
    /// Export a session transcript as Markdown, or as standalone HTML
    ///
    /// Prints the transcript to stdout, or writes it to a file with `--out`.
    /// Markdown matches `export_session_markdown`, `--html` matches `export_session_html`;
    /// both redact secrets and truncate tool results over 4 KiB.
    Export {
        /// Session ID to export
        session: String,

        /// Write the transcript to this file instead of stdout
        #[arg(long)]
        out: Option<std::path::PathBuf>,

        /// Write an offline standalone HTML report (inline style, CSP `default-src 'none'`, escaped text); never overwrites a file
        #[arg(long)]
        html: bool,

        /// Emit JSON instead of the raw transcript
        #[arg(long)]
        json: bool,
    },

    /// Serve the stable harness API on a local socket, for SDK clients.
    ///
    /// This is the endpoint the TypeScript SDK (`@horon-ai/agent-sdk`) connects to. It
    /// ships in the released binary on purpose: the API is only "generally
    /// available" if reaching it does not require a Rust toolchain and a
    /// source checkout. Every platform exposes it because the SDK starts this
    /// bridge on demand: a client that connects to the API socket on Windows
    /// spawns this subcommand exactly as it does on Unix, where the socket is a
    /// named pipe instead of a Unix socket.
    #[command(name = "api-bridge", alias = "api")]
    ApiBridge {
        /// Path of the API socket to listen on (default: `$XDG_RUNTIME_DIR/horon-agent-api.sock`,
        /// or a named pipe derived from the runtime directory on Windows)
        ///
        /// Named `--api-socket` rather than `--socket` because the global
        /// `--socket` already selects the *internal daemon* socket, and clap
        /// binds the global first: a subcommand `--socket` silently pointed
        /// both ends of the bridge at the same path.
        #[arg(long = "api-socket")]
        api_socket: Option<String>,

        /// Serve one API connection on stdin/stdout (for SSH SDK clients).
        /// Starts the shared daemon if needed; does not create an API socket. Unix only.
        #[arg(long, conflicts_with = "api_socket")]
        stdio: bool,

        /// Also serve the API on a TCP address (`IP:PORT`); every TCP connection
        /// must present a bearer token from `api-credentials`
        #[arg(long = "api-bind", value_name = "ADDR", conflicts_with = "stdio")]
        api_bind: Option<String>,

        /// Acknowledge that a TLS-terminating proxy fronts `--api-bind`; required
        /// for a non-loopback address because the bearer token is cleartext
        #[arg(long = "api-insecure-behind-proxy", requires = "api_bind")]
        api_insecure_behind_proxy: bool,
    },

    /// Manage the bearer tokens a TCP-exposed harness API accepts
    ApiCredentials(ApiCredentialsArgs),
}

#[derive(clap::Args, Debug)]
pub(crate) struct RuntimeStateCommand {
    #[command(subcommand)]
    pub(crate) action: RuntimeStateAction,
}

#[derive(Subcommand, Debug)]
pub(crate) enum RuntimeStateAction {
    /// List the live inputs of a session and which ones are undetermined
    Show {
        /// Session id whose journal to read
        #[arg(long)]
        session: String,

        /// Emit JSON instead of human-readable text
        #[arg(long)]
        json: bool,
    },

    /// Apply an explicit decision to an input whose outcome is unknown
    ResolveInput {
        /// Session id whose journal to settle
        #[arg(long)]
        session: String,

        /// The input id shown by `runtime-state show`
        #[arg(long)]
        input: String,

        /// What to do: retry runs the message again, cancel drops it
        #[arg(long, value_name = "ACTION")]
        action: String,
    },

    /// Hand the pending queue back to an older build, if the session is quiescent
    ExportLegacy {
        /// Session id to export
        #[arg(long)]
        session: String,

        /// Emit JSON instead of human-readable text
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum ServerCommand {
    /// Internal native client protocol bridge over stdin/stdout (for SSH attach)
    #[cfg(unix)]
    #[command(hide = true)]
    Stdio,

    /// Start the background server if it is not already running.
    Start {
        /// Emit JSON instead of human-readable text
        #[arg(long)]
        json: bool,
    },

    /// Internal: hold a lightweight connection open until stdin closes.
    #[command(hide = true)]
    Keepalive,

    /// Pin the shared server channel to an installed version.
    ///
    /// Defaults to the active `current` version. This only selects the daemon's
    /// binary; run `horon-agent server reload` separately to apply it.
    Promote {
        /// Installed version to promote (defaults to the current channel)
        version: Option<String>,

        /// Emit JSON instead of human-readable text
        #[arg(long)]
        json: bool,
    },

    /// Gracefully reload the running background server onto the newest binary.
    ///
    /// This is the preferred way to pick up an upgrade: the daemon hands its
    /// live sessions off to a freshly exec'd server (the same path `/reload`
    /// uses), so headless/swarm work is preserved instead of being killed. If
    /// no server is running, this is a no-op. Use `server stop --force` only
    /// when you need to hard-retire a wedged daemon.
    Reload {
        /// Reload even if the running server is already on the newest binary.
        #[arg(long)]
        force: bool,

        /// Wait for clients to disconnect and background work to finish.
        /// Return immediately. Older servers update on their next start.
        // Installers use the alias so a pinned, older CLI rejects the request
        // instead of treating an idle but connected session as safe to reload.
        #[arg(long, alias = "when-disconnected")]
        when_idle: bool,

        /// Emit JSON instead of human-readable text
        #[arg(long)]
        json: bool,
    },

    /// Stop the running background server and clear its socket.
    ///
    /// Prefer `server reload` after an upgrade; it preserves live sessions.
    /// `stop` terminates the daemon (SIGTERM, escalating to SIGKILL), which drops any in-flight headless/swarm sessions, so it requires `--force`.
    Stop {
        /// Confirm that terminating the daemon (and dropping live sessions) is intended.
        #[arg(long)]
        force: bool,

        /// Emit JSON instead of human-readable text
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum ApprovalsCommand {
    /// Record what should happen to one tool call that a run stopped on
    Resolve {
        /// Permission request id this verdict answers
        #[arg(long, value_name = "ID")]
        request_id: String,

        /// Tool call the verdict applies to. Needed only when the request can
        /// cover several calls; a call held by the approval mode names itself
        #[arg(long, value_name = "ID")]
        tool_call_id: Option<String>,

        /// What to do with the named call
        #[arg(long, value_enum)]
        verdict: ApprovalVerdictArg,

        /// Free-text note recorded with the verdict
        #[arg(long, value_name = "TEXT")]
        note: Option<String>,
    },

    /// Report and revoke stored scoped approval grants
    Grants(GrantsArgs),
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, ValueEnum)]
pub(crate) enum ApprovalVerdictArg {
    /// Run the named call again
    Retry,
    /// Skip the named call and continue without it
    Skip,
}

#[derive(Subcommand, Debug)]
pub(crate) enum CloudCommand {
    /// Move a live session (transcript, repo state, env notes) to a cloud host
    /// and keep working there. Your local files stay editable. Git reconciles
    /// both sides when the session comes back with `horon-agent cloud return`.
    Move {
        /// Session ID or name. Defaults to the session this command runs in.
        #[arg(long)]
        session: Option<String>,
        #[command(flatten)]
        target: CloudMoveTarget,
        /// Allow moving while the session is mid-turn (the agent itself runs /cloud).
        #[arg(long)]
        allow_active: bool,
        /// Prepare and verify only. Do not hand ownership to the cloud host.
        #[arg(long)]
        dry_run: bool,
        /// After a successful move, attach this terminal to the cloud session.
        #[arg(long)]
        attach: bool,
        #[arg(long, help = JSON_HELP)]
        json: bool,
    },

    /// Bring a moved session back: pull the cloud transcript and merge its git
    /// work into your local checkout with a normal 3-way merge.
    Return {
        #[arg(long, help = SESSION_HELP)]
        session: Option<String>,
        #[command(flatten)]
        target: CloudMoveTarget,
        /// Bring the work back as refs only (refs/horon-agent-cloud/<session>/*) without touching the working tree.
        #[arg(long)]
        refs_only: bool,
        /// After returning, resume the session in this terminal.
        #[arg(long)]
        attach: bool,
        #[arg(long, help = JSON_HELP)]
        json: bool,
    },

    /// Show where moved sessions live and how their repos have diverged.
    Where {
        #[arg(long, help = SESSION_HELP)]
        session: Option<String>,
        #[arg(long, help = JSON_HELP)]
        json: bool,
    },

    /// Attach this terminal to a session that lives on a cloud host.
    Attach {
        #[arg(long, help = SESSION_HELP)]
        session: Option<String>,
    },

    /// Internal: remote side of `cloud move` (reads a bundle tarball on stdin).
    #[command(hide = true)]
    Receive {
        #[arg(long, help = JSON_HELP)]
        json: bool,
    },

    /// Internal: remote side of `cloud move` commit phase.
    #[command(hide = true)]
    Activate {
        #[arg(long, help = SESSION_HELP)]
        session: String,
        #[arg(long)]
        epoch: u64,
    },

    /// Internal: remote side of `cloud return` (writes a bundle tarball to stdout).
    #[command(hide = true)]
    Export {
        #[arg(long, help = SESSION_HELP)]
        session: String,
        #[arg(long)]
        epoch: u64,
    },

    /// Check that a cloud host is reachable and runs a compatible horon-agent
    /// before moving a session. It sends no session data and creates nothing on the host.
    Doctor {
        #[command(flatten)]
        target: CloudMoveTarget,
        /// Emit JSON instead of one line of text
        #[arg(long)]
        json: bool,
    },
}

#[derive(Parser, Debug, Clone, Default)]
pub(crate) struct CloudMoveTarget {
    /// SSH host alias for the cloud machine. Defaults to [cloud] host in config or $HORON_AGENT_CLOUD_HOST.
    #[arg(long)]
    pub(crate) host: Option<String>,
    /// Remote horon-agent binary (name or path). Defaults to `horon-agent`.
    #[arg(long)]
    pub(crate) remote_binary: Option<String>,
    /// Local command used in place of `ssh <host>` (for tests and custom
    /// transports). Receives the remote shell command as its final argument.
    /// Also read from $HORON_AGENT_CLOUD_TRANSPORT.
    #[arg(long, hide = true)]
    pub(crate) transport: Option<String>,
}

#[derive(Subcommand, Debug)]
pub(crate) enum ModelCommand {
    /// List model names you can pass to -m/--model
    List {
        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,

        /// Show provider/selection summary before the list
        #[arg(long)]
        verbose: bool,
        #[command(flatten)]
        filter: ModelListFilter,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum SessionCommand {
    /// Rename a saved session's human-readable name/title
    Rename {
        /// Session ID or memorable short name, e.g. fox
        session: String,

        /// New session name/title
        #[arg(required_unless_present = "clear")]
        name: Option<String>,

        /// Clear the custom session name/title
        #[arg(long, conflicts_with = "name")]
        clear: bool,

        /// Emit JSON instead of human-readable output
        #[arg(long)]
        json: bool,
    },

    /// Preview or reclaim regenerable cache files of inactive sessions
    Cache(CacheArgs),
    /// Preview, or with --apply change, the working root a saved session resumes in
    Move(SessionMoveArgs),

    /// Show one session's layout, heads, archive state and damage, read-only
    Inspect {
        #[arg(help = SESSION_HELP)]
        session: String,

        #[arg(long, help = JSON_HELP)]
        json: bool,
    },

    /// Preview what restoring one session and its owned children would touch,
    /// read-only. Resuming stays with `--resume`.
    Recovery {
        #[arg(help = SESSION_HELP)]
        session: String,

        #[arg(long, help = JSON_HELP)]
        json: bool,
    },

    /// Validate session originals without repairing them
    Doctor {
        /// Check this session only. Defaults to every stored session.
        session: Option<String>,

        #[arg(long, help = JSON_HELP)]
        json: bool,
    },

    /// Migrate legacy originals into the event store (dry run unless --apply)
    Migrate {
        /// Sessions to migrate; --all takes every legacy original in the source HOME instead
        session: Vec<String>,

        /// Migrate every legacy original in the source HOME
        #[arg(long, required_unless_present = "session")]
        all: bool,

        /// Legacy HOME to read. Defaults to this HOME. Originals are never modified.
        #[arg(long)]
        from: Option<String>,

        /// Perform the migration. Without this flag the command only reports the plan.
        #[arg(long, conflicts_with = "dry_run")]
        apply: bool,

        /// Report the plan only. This is the default; the flag exists so scripts can say it out loud.
        #[arg(long)]
        dry_run: bool,

        /// Also import display metadata that exists only in the old SQLite index
        #[arg(long, hide = !super::index_import::AVAILABLE)]
        legacy_index: bool,

        #[arg(long, help = JSON_HELP)]
        json: bool,
    },

    /// List Git worktrees around the current directory and sessions moved by Horon
    Worktrees(WorktreesArgs),

    /// Preview, apply or undo moving a session into a new managed Git worktree
    MoveToWorktree(MoveToWorktreeArgs),

    /// Remove a worktree that `move-to-worktree` created, never past uncommitted changes
    RemoveWorktree(RemoveWorktreeArgs),

    /// Write a structure-preserving anonymized export of a session for diagnostics
    Anonymize(AnonymizeArgs),

    /// Export one session's original events and blobs to a directory
    Export {
        #[arg(help = SESSION_HELP)]
        session: String,

        /// New directory to write the bundle into. Must not exist.
        #[arg(long)]
        output: String,

        #[arg(long, help = JSON_HELP)]
        json: bool,
    },

    /// Preview a Claude Code or Codex transcript file; import it with --apply
    ImportTranscript(ImportTranscriptArgs),

    /// Import an exported bundle into this store
    Import {
        /// Bundle directory written by `session export`
        input: String,

        #[arg(long, help = JSON_HELP)]
        json: bool,
    },

    /// Write the current projection back to the legacy layout in another HOME
    ExportLegacy {
        #[arg(help = SESSION_HELP)]
        session: String,

        /// HOME to write `sessions/<id>.json` into. Must differ from this HOME.
        #[arg(long)]
        output: String,

        /// Branch head to export when the session has diverged heads
        #[arg(long)]
        head: Option<String>,

        #[arg(long, help = JSON_HELP)]
        json: bool,
    },

    /// Salvage the verified prefix of a session into a new store root
    RecoverTo {
        #[arg(help = SESSION_HELP)]
        session: String,

        /// New store root. Must not exist and must not overlap the source.
        #[arg(long)]
        output: String,

        #[arg(long, help = JSON_HELP)]
        json: bool,
    },

    /// Choose which branch of a session goes on here, after an import of a copy
    /// that another machine had continued
    Select {
        #[arg(help = SESSION_HELP)]
        session: String,
        /// Head to continue, or its first characters. `session inspect` lists them
        head: String,

        #[arg(long, help = JSON_HELP)]
        json: bool,
    },

    /// Hide a session from the lists. It stays on disk, and `session restore` shows it again
    Archive {
        #[arg(help = SESSION_HELP)]
        session: String,

        #[arg(long, help = JSON_HELP)]
        json: bool,
    },

    /// Show an archived session in the lists again
    Restore {
        #[arg(help = SESSION_HELP)]
        session: String,

        #[arg(long, help = JSON_HELP)]
        json: bool,
    },

    /// Permanently delete a session and everything stored for it
    ///
    /// Unlike `archive`, nothing can be restored afterwards. The transcript,
    /// todos, the goal attachment, artifacts and the runtime journal all go.
    /// A session that is open in a running daemon is refused.
    Delete {
        #[arg(help = SESSION_HELP)]
        session: String,

        /// Delete without asking for confirmation
        #[arg(long)]
        yes: bool,

        #[arg(long, help = JSON_HELP)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum AmbientCommand {
    /// Show ambient mode status
    Status,
    /// Show recent ambient activity log
    Log,
    /// Manually trigger an ambient cycle
    Trigger,
    /// Stop ambient mode
    Stop,
}

#[derive(Subcommand, Debug)]
pub(crate) enum MemoryCommand {
    /// List all stored memories
    List {
        /// Filter by scope
        #[arg(short, long, default_value = "all", value_parser = ["project", "global", "all"])]
        scope: String,

        /// Filter by tag
        #[arg(short, long)]
        tag: Option<String>,
    },

    /// Search memories by query
    Search {
        /// Search query
        query: String,

        /// Use Jev relevance decisions instead of local keyword search (requires Jev access)
        #[arg(short, long)]
        semantic: bool,
    },

    /// Export memories to a JSON file
    Export {
        /// Output file path
        output: String,

        /// Export scope
        #[arg(short, long, default_value = "all", value_parser = ["project", "global", "all"])]
        scope: String,
    },

    /// Import memories from a JSON file
    Import {
        /// Input file path
        input: String,

        /// Import scope
        #[arg(short, long, default_value = "project", value_parser = ["project", "global"])]
        scope: String,

        /// Overwrite existing memories with same ID
        #[arg(long)]
        overwrite: bool,
    },

    /// Show memory statistics
    Stats,

    /// Clear test memory storage (used by debug sessions)
    ClearTest,

    /// Import the pre-wiki JSON memory files into the memory wiki
    Migrate {
        /// Report what would be imported without writing anything
        #[arg(long)]
        dry_run: bool,
    },
}

#[cfg(test)]
mod tests;
