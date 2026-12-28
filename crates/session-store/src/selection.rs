//! The branch this machine works on when a session has more than one head.
//!
//! The choice is host-local state beside the event log, never an event, so an
//! event exchange does not carry it. A reader that ignores it shows the point
//! where the branches part instead of the session a person last worked in.
use crate::cache_io::json_error;
use crate::*;
use std::collections::BTreeSet;
use std::path::Path;

/// The head this machine last selected, mirroring the facade rule: an explicit
/// `false` flag means no selection, so diverged heads stay refused.
///
/// # Errors
/// Returns read failures and malformed selection files.
pub fn selected(paths: &SessionPaths, id: &SessionId) -> Result<Option<EventId>, StoreError> {
    let directory = paths.session_dir(id)?;
    if read_json::<bool>(&directory.join("local-head-explicit.json"))? == Some(false) {
        return Ok(None);
    }
    read_json(&directory.join("local-head.json"))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, StoreError> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(json_error),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Project a session for display: the selected branch, or what every branch
/// shares when this machine selected none of several.
///
/// # Errors
/// Propagates selection, graph and projection errors.
pub fn replay(paths: &SessionPaths, id: &SessionId, graph: &EventGraph) -> Result<Projection, StoreError> {
    let selected = selected(paths, id)?.filter(|head| graph.event(head).is_some());
    match graph.replay(selected.as_ref()) {
        Err(error) if error.code == StoreErrorCode::ConflictHeads => graph.replay(Some(&graph.shared_head()?)),
        view => view,
    }
}

/// Take over the branch the exporter of a finished import worked on.
///
/// Reports whether `head` is this machine's selection afterwards. A machine
/// that already selected a branch, or that holds a head the exporter does not
/// know, keeps its own state: there the histories really diverged.
///
/// # Errors
/// Refuses a head that cannot be replayed, a busy session and failed durability.
pub fn adopt(
    paths: &SessionPaths,
    id: &SessionId,
    exported_heads: &BTreeSet<EventId>,
    head: &EventId,
) -> Result<bool, StoreError> {
    if let Some(own) = selected(paths, id)? {
        return Ok(own == *head);
    }
    let graph = EventGraph::open(paths, id)?;
    if !graph.heads().iter().all(|own| exported_heads.contains(own)) {
        return Ok(false);
    }
    publish(paths, id, &graph, head)?;
    Ok(true)
}

/// Continue `head` on this machine. The other branches stay stored.
///
/// # Errors
/// Refuses a head that cannot be replayed, a busy session and failed durability.
pub fn select(paths: &SessionPaths, id: &SessionId, head: &EventId) -> Result<(), StoreError> {
    publish(paths, id, &EventGraph::open(paths, id)?, head)
}

fn publish(paths: &SessionPaths, id: &SessionId, graph: &EventGraph, head: &EventId) -> Result<(), StoreError> {
    graph.replay(Some(head))?;
    // Held for the publication, so no other process commits to another branch.
    let _writer =
        BlockingWriter::lock_for_exchange(paths.clone(), id.clone(), (Box::new(|_| Ok(())), ReadProbe::default()))?;
    let directory = paths.session_dir(id)?;
    let mut disk = crate::blobs::Disk::new(Box::new(|_| Ok(())), paths.sync_mode());
    // The flag names the head file, so it is published last.
    for (name, value) in [
        ("local-head.json", serde_json::to_vec(head)),
        ("local-head-explicit.json", serde_json::to_vec(&true)),
    ] {
        crate::cache_io::publish(
            &mut disk,
            &directory.join(name),
            &value.map_err(json_error)?,
            &ReadProbe::default(),
        )?;
    }
    Ok(())
}
