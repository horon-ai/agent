//! stdio JSONL RPC mode: a line-oriented protocol a host process drives.
//!
//! `horon-agent rpc` (or `horon-agent --mode rpc`) speaks this mode on stdin and
//! stdout: commands in, frames out, one JSON object per line, no chunking.
//! The protocol contract this implements, and the parts of it Horon cannot
//! serve, are in `packages/docs-site/reference/protocol/rpc.mdx`.
//!
//! The transport is version 1 only: one JSON object per line, no chunking, so a
//! frame over [`frame::MAX_FRAME_BYTES`] is reported as `rpc_frame_error` rather
//! than sent.

use anyhow::Result;

mod adapter;
mod command;
mod frame;
mod link;
mod mapper;
mod state;
#[cfg(test)]
mod tests;

/// Entry point shared by the `rpc` subcommand and the `--mode rpc` flag.
pub(crate) async fn run_rpc_command(args: &crate::cli::args::Args, session_dir: Option<String>) -> Result<()> {
    crate::server::hosted_tenant::enforce_at_startup()?;
    let provider = args.provider.clone();
    let (model, provider_profile, resume) = (args.model.clone(), args.provider_profile.clone(), args.resume.clone());
    crate::env::set_var("HORON_AGENT_NON_INTERACTIVE", "1");
    crate::env::set_var("HORON_AGENT_PROTOCOL_MODE", "rpc");
    // The host does not open a terminal for this process, so tool output must
    // never be routed to one.
    if let Some(dir) = session_dir.as_deref().filter(|dir| !dir.trim().is_empty()) {
        // Accepted for compatibility only: sessions live under the Horon home.
        crate::logging::warn(&format!(
            "rpc: --session-dir {dir} is ignored; sessions are stored under the Horon home"
        ));
    }
    let cwd = match std::env::current_dir() {
        Ok(cwd) => Some(cwd),
        Err(error) => {
            crate::logging::warn(&format!("rpc: working directory unavailable: {error}"));
            None
        }
    };
    adapter::run(adapter::Start {
        launch: link::Launch {
            provider,
            model,
            provider_profile,
            cwd,
            connector: None,
        },
        resume: resume.as_deref(),
        plan_mode: args.plan,
        out: Box::new(tokio::io::stdout()),
        input: Box::new(tokio::io::BufReader::new(tokio::io::stdin())),
    })
    .await
}
