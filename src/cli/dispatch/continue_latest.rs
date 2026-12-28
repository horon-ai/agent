use std::path::Path;

use anyhow::Result;

use super::{Args, Command, output, resolve_resume_arg};
use crate::session::event_store_api as store;

pub(super) fn resolve(args: &mut Args) -> Result<()> {
    // `run` loads the session itself, appends to it and ends. Every other
    // command hands the id to a server.
    let resumes_here = matches!(args.command, Some(Command::Run { .. }));
    find(args, resumes_here)?;
    if resumes_here && let Some(id) = args.resume.as_deref() {
        store::resume_once::name(&store::SessionId::parse(id)?);
    }
    Ok(())
}

fn find(args: &mut Args, resumes_here: bool) -> Result<()> {
    if args.continue_latest {
        let cwd = std::env::current_dir()?.canonicalize()?;
        let home = crate::storage::horon_agent_dir()?;
        let home = if home.try_exists()? { home.canonicalize()? } else { home };
        let session_id = latest_workspace_session(&home, &cwd, resumes_here)?;
        output::stderr_info(format!("Continuing session {session_id}"));
        args.resume = Some(session_id);
        return Ok(());
    }
    if args.resume.as_deref() == Some("") {
        if args.command.is_some() {
            anyhow::bail!(
                "--resume requires a session id when combined with a subcommand; run `horon --resume` to list available sessions"
            );
        }
        return Ok(());
    }
    resolve_resume_arg(args)
}

pub(super) fn latest_workspace_session(home: &Path, cwd: &Path, resumes_here: bool) -> Result<String> {
    let paths = store::SessionPaths::new(home.join("sessions"));
    let no_session = || anyhow::anyhow!("No eligible saved session in workspace {}", cwd.display());
    if !paths.root().try_exists()? {
        return Err(no_session());
    }
    let rows = crate::cli::sessions::saved_sessions(&paths, resumes_here)?;
    rows.into_iter()
        .filter(|row| !row.archived)
        // A reviewer, a worker or the advisor can end after the conversation it
        // serves. The person never typed into it.
        .filter(|row| !row.has_parent || row.branch)
        .filter(|row| {
            row.working_dir.as_deref().map(Path::new).is_some_and(|path| {
                path == cwd || (path.is_absolute() && path.canonicalize().is_ok_and(|path| path == cwd))
            })
        })
        .max_by(|a, b| {
            a.last_active_at_ms
                .unwrap_or_else(|| a.updated_at.timestamp_millis())
                .cmp(&b.last_active_at_ms.unwrap_or_else(|| b.updated_at.timestamp_millis()))
                .then_with(|| b.session_id.cmp(&a.session_id))
        })
        .map(|row| row.session_id.as_str().to_owned())
        .ok_or_else(no_session)
}
