use super::*;
use crate::{BlockingWriter, EventDraft, EventId, EventKind, KnownEventKind, OriginId, ReadProbe, SessionMetadata};
use horon_agent_time::Timestamp;
use std::sync::{TryLockError, mpsc};
#[path = "../tests/support/mod.rs"]
mod support;

static OBSERVERS: LazyLock<Mutex<HashMap<PathBuf, mpsc::Sender<()>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) fn before_lock(gate: &Gate) {
    if matches!(gate.held.try_lock(), Err(TryLockError::WouldBlock))
        && let Some(observer) = OBSERVERS.lock().expect("observers").remove(&gate.key)
    {
        let _ = observer.send(());
    }
}

fn seeded() -> Result<(SessionPaths, SessionId), StoreError> {
    let paths = SessionPaths::new(support::temp_root("cache-coordination"));
    let id = SessionId::parse("cache")?;
    let root = EventDraft::new(
        id.clone(),
        EventId::new_v4(),
        None,
        OriginId::new_v4(),
        Timestamp::UNIX_EPOCH,
        EventKind::new(KnownEventKind::SessionCreated),
        serde_json::json!({"metadata": SessionMetadata::default(), "branch_root": false}),
    )
    .seal()?;
    let mut writer = BlockingWriter::open(paths.clone(), id.clone())?;
    writer.enable_cache(ReadProbe::default());
    writer.append(&root)?;
    drop(writer);
    Ok((paths, id))
}

#[test]
fn a_regular_writer_remains_busy_and_failed_startup_leaves_no_gate() -> Result<(), StoreError> {
    let (paths, id) = seeded()?;
    let owner = BlockingWriter::open(paths.clone(), id.clone())?;
    let result = with_cache_repair(&paths, &id, || BlockingWriter::open(paths.clone(), id.clone()));
    assert_eq!(result.err().map(|error| error.code), Some(StoreErrorCode::Busy));
    let gate_key = key(&paths, &id)?;
    assert!(!GATES.lock().expect("registry").contains_key(&gate_key));
    drop(owner);
    drop(with_cache_repair(&paths, &id, || {
        BlockingWriter::open(paths.clone(), id.clone())
    })?);
    assert!(!GATES.lock().expect("registry").contains_key(&gate_key));
    std::fs::remove_dir_all(paths.root())?;
    Ok(())
}
