/// Inspect and manage named subagent definitions without starting a session.
///
/// Without a subcommand this lists every definition, like `list`.
#[derive(clap::Args, Debug)]
#[command(args_conflicts_with_subcommands = true)]
pub(crate) struct AgentsArgs {
    #[command(subcommand)]
    pub(crate) action: Option<AgentsCommand>,

    /// Emit JSON instead of plain text
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(clap::Subcommand, Debug)]
pub(crate) enum AgentsCommand {
    /// List every definition with its effective model and effort
    List {
        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },
    /// Show one definition, including its prompt
    Show {
        /// Subagent name
        name: String,
        /// Emit JSON instead of plain text
        #[arg(long)]
        json: bool,
    },
    /// Create a custom definition
    Create {
        /// Subagent name: lowercase letters, digits, '-' or '_'
        name: String,
        /// One-line summary the parent model sees when choosing a subagent
        #[arg(long, allow_hyphen_values = true)]
        description: String,
        /// Role prompt text
        #[arg(
            long,
            allow_hyphen_values = true,
            required_unless_present = "prompt_file",
            conflicts_with = "prompt_file"
        )]
        prompt: Option<String>,
        /// Read the role prompt from this file
        #[arg(long, value_name = "PATH")]
        prompt_file: Option<std::path::PathBuf>,
        /// Comma-separated tool allow list, or `all` for no restriction
        #[arg(long, value_name = "A,B")]
        tools: Option<String>,
        /// Model id or `role:<name>` the subagent runs on
        #[arg(long)]
        model: Option<String>,
        /// Reasoning effort: none, minimal, low, medium, high, xhigh, max or inherit
        #[arg(long)]
        effort: Option<String>,
        /// Write to <workspace>/.horon/agents (needs a trusted workspace)
        #[arg(long)]
        project: bool,
    },
    /// Change fields of a definition; editing a built-in writes an overriding copy
    Edit {
        /// Subagent name
        name: String,
        /// New description
        #[arg(long, allow_hyphen_values = true)]
        description: Option<String>,
        /// New role prompt text
        #[arg(long, allow_hyphen_values = true, conflicts_with = "prompt_file")]
        prompt: Option<String>,
        /// Read the new role prompt from this file
        #[arg(long, value_name = "PATH")]
        prompt_file: Option<std::path::PathBuf>,
        /// Comma-separated tool allow list, or `all` for no restriction
        #[arg(long, value_name = "A,B|all")]
        tools: Option<String>,
        /// Model id, `role:<name>` or inherit; `default` removes the value
        #[arg(long, value_name = "MODEL|default")]
        model: Option<String>,
        /// Reasoning effort or inherit; `default` removes the value
        #[arg(long, value_name = "EFFORT|default")]
        effort: Option<String>,
        /// Write a built-in's overriding copy to <workspace>/.horon/agents
        #[arg(long)]
        project: bool,
    },
    /// Rename a custom definition and move its settings
    Rename {
        /// Current name
        old: String,
        /// New name
        new: String,
    },
    /// Delete a custom definition and its settings
    Delete {
        /// Subagent name
        name: String,
    },
    /// Restore a built-in definition: remove its overriding copy and settings
    Reset {
        /// Built-in subagent name
        name: String,
        /// Also remove the project copy (needs a trusted workspace)
        #[arg(long)]
        project: bool,
    },
    /// Set the model and effort of one subagent, or of every subagent with `all`
    Set {
        /// Subagent name, or `all`
        target: String,
        /// Model id, `role:<name>`, `inherit` or `default` (remove the setting)
        #[arg(long, allow_hyphen_values = true)]
        model: Option<String>,
        /// Effort level, `inherit` or `default` (remove the setting)
        #[arg(long, allow_hyphen_values = true)]
        effort: Option<String>,
    },
}
