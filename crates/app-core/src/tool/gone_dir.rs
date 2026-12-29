//! A session whose working directory is gone, most often because the user
//! renamed the project folder.
//!
//! The file tools create missing parent directories, so without this check a
//! write brings the old folder back with one file in it, away from the project.

use super::{ToolContext, ToolEffects, ToolRejected, lifecycle, path_policy};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(super) fn bash_message(dir: &Path, session_id: &str) -> String {
    format!(
        "The session's working directory does not exist: {}. Create it, or pass `cwd` with a directory that exists. \
         If the user renamed it, they can run `horon session move {session_id} <new folder> --apply`.",
        dir.display(),
    )
}

pub(super) fn write_refusal(dir: &Path, session_id: &str) -> String {
    format!(
        "Nothing was written. The session's working directory does not exist: {}. Name a path inside an existing \
         directory, or wait for the user to move the session. If the user renamed it, they can run \
         `horon session move {session_id} <new folder> --apply`.",
        dir.display(),
    )
}

/// Return the session's missing working directory when any target path points
/// into it, checking both the raw path (so unnormalized `dir/../other` cannot
/// make `create_dir_all` recreate `dir`) and the resolved realpath (so symlinked
/// ancestors or `other/../dir` cannot bypass the prefix check).
pub(super) fn missing_working_dir_for<'ctx, 'p>(
    ctx: &'ctx ToolContext,
    paths: impl IntoIterator<Item = &'p Path>,
) -> Option<&'ctx Path> {
    let dir = ctx
        .working_dir
        .as_deref()
        .filter(|dir| !dir.as_os_str().is_empty() && !dir.is_dir())?;
    let real_dir = path_policy::resolve_target_realpath(dir);
    paths
        .into_iter()
        .any(|path| {
            path.starts_with(dir)
                || real_dir.as_ref().is_ok_and(|real_dir| {
                    path_policy::resolve_target_realpath(path).is_ok_and(|real_path| real_path.starts_with(real_dir))
                })
        })
        .then_some(dir)
}

pub(super) fn refuse(
    names: (&str, &str),
    input: &Value,
    effects: ToolEffects,
    policy_on_self: bool,
    ctx: &ToolContext,
) -> Result<(), ToolRejected> {
    if !policy_on_self {
        return Ok(());
    }
    // A command names its own directory, and may be the one that creates this one.
    let files_only = (effects.writes() || effects.appends()) && !effects.processes();
    if !files_only {
        return Ok(());
    }
    let Some(dir) = ctx
        .working_dir
        .as_deref()
        .filter(|dir| !dir.as_os_str().is_empty() && !dir.is_dir())
    else {
        return Ok(());
    };
    let paths = path_policy::named_paths(names.1, input, Some(dir));
    if missing_working_dir_for(ctx, paths.iter().map(PathBuf::as_path)).is_some() {
        lifecycle::blocked(names, input, ctx, "gone_dir", None);
        return Err(ToolRejected(write_refusal(dir, &ctx.session_id)));
    }
    Ok(())
}
