//! A session whose working directory is gone, most often because the user
//! renamed the project folder.
//!
//! The file tools create missing parent directories, so without this check a
//! write brings the old folder back with one file in it, away from the project.

use super::{ToolContext, ToolEffects, ToolRejected, lifecycle, path_policy};
use serde_json::Value;
use std::path::Path;

pub(super) fn message(dir: &Path, session_id: &str) -> String {
    format!(
        "The session's working directory does not exist: {}. Create it, or name a directory that exists. If the user \
         renamed it, they can run `horon session move {session_id} <new folder> --apply`.",
        dir.display(),
    )
}

pub(super) fn refuse(tool: &str, input: &Value, effects: ToolEffects, ctx: &ToolContext) -> Result<(), ToolRejected> {
    // A command names its own directory, and may be the one that creates this one.
    let files_only = (effects.writes() || effects.appends()) && !effects.processes();
    match ctx.working_dir.as_deref() {
        Some(dir)
            if files_only
                && !dir.is_dir()
                && path_policy::named_paths(tool, input, Some(dir))
                    .iter()
                    .any(|path| path.starts_with(dir)) =>
        {
            lifecycle::blocked((tool, tool), input, ctx, "gone_dir", None);
            Err(ToolRejected(format!(
                "Nothing was written. {}",
                message(dir, &ctx.session_id)
            )))
        }
        _ => Ok(()),
    }
}
