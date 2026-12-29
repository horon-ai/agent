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
    if !args.continue_latest
        && let Some(id) = args.resume.as_deref().filter(|id| !id.is_empty())
        && let Ok(Some(dir)) = crate::session::Session::lightweight_working_directory(id)
        && !dir.trim().is_empty()
        && !Path::new(&dir).is_dir()
    {
        output::stderr_info(format!(
            "The folder of this session, {dir}, is gone. {}",
            move_hint(id, "<new folder>")
        ));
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

/// How a session follows a folder that was renamed or moved.
fn move_hint(id: &str, to: &str) -> String {
    format!("If you renamed or moved it, run `horon session move {id} {to} --apply`")
}

pub(super) fn latest_workspace_session(home: &Path, cwd: &Path, resumes_here: bool) -> Result<String> {
    let paths = store::SessionPaths::new(home.join("sessions"));
    let no_session = |renamed: Option<String>| {
        let renamed = renamed.map_or(String::new(), |hint| format!("\n{hint}"));
        anyhow::anyhow!("No eligible saved session in workspace {}{renamed}", cwd.display())
    };
    if !paths.root().try_exists()? {
        return Err(no_session(None));
    }
    let rows = crate::cli::sessions::saved_sessions(&paths, resumes_here)?;
    // A reviewer, a worker or the advisor can end after the conversation it
    // serves. The person never typed into it.
    let latest_in = |fits: &dyn Fn(&Path) -> bool| {
        rows.iter()
            .filter(|row| !row.archived && (!row.has_parent || row.branch))
            .filter(|row| row.working_dir.as_deref().map(Path::new).is_some_and(fits))
            .max_by(|a, b| {
                a.last_active_at_ms
                    .unwrap_or_else(|| a.updated_at.timestamp_millis())
                    .cmp(&b.last_active_at_ms.unwrap_or_else(|| b.updated_at.timestamp_millis()))
                    .then_with(|| b.session_id.cmp(&a.session_id))
            })
    };
    let here = |path: &Path| path == cwd || (path.is_absolute() && path.canonicalize().is_ok_and(|path| path == cwd));
    if let Some(row) = latest_in(&here) {
        return Ok(row.session_id.as_str().to_owned());
    }
    // This folder under its old name: a sibling that is gone, or one of the same
    // name elsewhere. Canonicalize the old parent when it still exists so a
    // stored uncanonicalized path (Windows `C:\...` vs `\\?\C:\...`, or a
    // symlinked parent on Unix) still matches `cwd.parent()`.
    let same_parent = |path: &Path| {
        let (Some(old_parent), Some(cwd_parent)) = (path.parent(), cwd.parent()) else {
            return false;
        };
        old_parent == cwd_parent || old_parent.canonicalize().is_ok_and(|parent| parent == cwd_parent)
    };
    let same_name = |path: &Path| {
        matches!(
            (path.file_name(), cwd.file_name()),
            (Some(old_name), Some(cwd_name)) if old_name == cwd_name
        )
    };
    let was_here = |path: &Path| {
        path.is_absolute() && (same_parent(path) || same_name(path)) && !path.try_exists().unwrap_or(true)
    };
    Err(no_session(latest_in(&was_here).map(|row| {
        format!(
            "The last session of {} has no folder any more. {}",
            row.working_dir.as_deref().unwrap_or("that folder"),
            move_hint(row.session_id.as_str(), ".")
        )
    })))
}
