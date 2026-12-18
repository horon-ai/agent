//! Account at successful filesystem mutation boundaries, never tool previews.
use super::ToolContext;
use horon_agent_harness_api::SessionEditStats;
use similar::{DiffOp, TextDiff};

pub(super) fn changed_lines(old: &str, new: &str, approximate: bool) -> SessionEditStats {
    if old == new {
        return SessionEditStats {
            approximate,
            ..Default::default()
        };
    }
    let mut stats = SessionEditStats {
        approximate,
        ..Default::default()
    };
    for op in TextDiff::from_lines(old, new).ops() {
        match *op {
            DiffOp::Equal { .. } => {}
            DiffOp::Delete { old_len, .. } => stats.removed += old_len as u64,
            DiffOp::Insert { new_len, .. } => stats.added += new_len as u64,
            DiffOp::Replace { old_len, new_len, .. } => {
                stats.removed += old_len as u64;
                stats.added += new_len as u64;
            }
        }
    }
    stats
}

pub(super) async fn record_counts(ctx: &ToolContext, stats: SessionEditStats) {
    if super::session_is_memory_only(&ctx.session_id) {
        return;
    }
    let id = ctx.session_id.clone();
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let dir = crate::storage::horon_agent_dir()?.join("sessions");
        horon_agent_harness_api::record_session_edit(&dir, &id, stats)?;
        Ok(())
    })
    .await;
    match result {
        Ok(Ok(())) => (),
        other => crate::logging::warn(&format!("Could not persist session edit counts: {other:?}")),
    }
}

pub(super) async fn record(ctx: &ToolContext, old: &str, new: &str, approximate: bool) {
    if super::session_is_memory_only(&ctx.session_id) {
        return;
    }
    record_counts(ctx, changed_lines(old, new, approximate)).await;
}
