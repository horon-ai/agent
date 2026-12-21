//! Option groups shared by the `run` command.

#[derive(clap::Args, Debug, Default)]
pub(crate) struct RunModelOverrides {
    /// Reasoning effort for the selected model
    #[arg(long, value_name = "EFFORT")]
    pub(crate) thinking: Option<String>,

    /// OpenAI service tier (off, priority, fast, or ultrafast where supported)
    #[arg(long, value_name = "TIER")]
    pub(crate) service_tier: Option<String>,

    /// Turn the session advisor on or off for this run, overriding `[advisor] enabled`
    #[arg(long, value_name = "on|off", value_parser = ["on", "off"])]
    pub(crate) advisor: Option<String>,

    /// Ask before file-changing calls (`write`) or every non-read call (`all`) for this run; never weakens the configured mode
    #[arg(long, value_name = "write|all", value_parser = ["write", "all"])]
    pub(crate) approval: Option<String>,

    /// Replace the system prompt for this run (text, or @file); the tool definitions still apply
    #[arg(long, value_name = "TEXT|@FILE")]
    pub(crate) system_prompt: Option<String>,

    /// Add text after the composed system prompt for this run (text, or @file; at most 16 KiB)
    #[arg(long, value_name = "TEXT|@FILE")]
    pub(crate) append_system_prompt: Option<String>,

    /// Answer with JSON that matches this JSON Schema (text, or @file) and print only that; fail when no result matches
    #[arg(long, value_name = "SCHEMA|@FILE", conflicts_with_all = ["print_thoughts", "a2ui", "a2ui_catalog"])]
    pub(crate) output_schema: Option<String>,

    /// Use this persona for the run: `horon`, a global persona id, or `project:<id>` from the working directory
    #[arg(long, value_name = "PERSONA")]
    pub(crate) persona: Option<String>,

    /// Layer a TOML file over config.toml for this run only; repeatable, later files win per key
    #[arg(long = "config", value_name = "FILE")]
    pub(crate) config_overlay: Vec<std::path::PathBuf>,
    /// With `--plan`, approve the plan the model submits instead of waiting for an answer
    #[arg(long, requires = "plan")]
    pub(crate) approve_plan: bool,

    /// Enable A2UI v1.0 declarative UI output for this run
    #[arg(long)]
    pub(crate) a2ui: bool,

    /// Supported A2UI catalog URI for this run (repeatable; implies `--a2ui`)
    #[arg(long = "a2ui-catalog", value_name = "URI")]
    pub(crate) a2ui_catalog: Vec<String>,
}
