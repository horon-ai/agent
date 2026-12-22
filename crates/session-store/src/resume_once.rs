//! The session a short-lived process resumes, read once.
//!
//! `horon-agent run --continue` finds a session, loads it, appends to it and
//! ends. Finding, loading and opening the writer each validate the whole
//! original log, and the derived files the first two would publish for it are
//! stale as soon as the third appends. A process that names its session here
//! validates that log once. A later step takes the same report while the log is
//! still the exact file it was made from, and reads the log again otherwise.
use crate::cache_io::Stamp;
use crate::{ReadProbe, ScanReport, SessionId, SessionPaths, StoreError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

struct Resumed {
    id: SessionId,
    /// Whether the process said that it resumes this session, or only that it
    /// may.
    named: bool,
    read: Option<(Stamp, Arc<ScanReport>)>,
}

static RESUMED: Mutex<Option<Resumed>> = Mutex::new(None);

fn resumed() -> MutexGuard<'static, Option<Resumed>> {
    RESUMED.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Resumed {
    fn report(&mut self, paths: &SessionPaths, probe: &ReadProbe) -> Result<Arc<ScanReport>, StoreError> {
        let log = paths.events_log(&self.id)?;
        let before = Stamp::optional(&log)?;
        if let Some((stamp, report)) = &self.read
            && before.as_ref() == Some(stamp)
        {
            return Ok(Arc::clone(report));
        }
        let report = Arc::new(crate::recovery::scan_observed(paths, &self.id, probe)?);
        // No stamp describes a log that changed while it was read.
        let after = Stamp::optional(&log)?;
        self.read = before
            .filter(|before| after.as_ref() == Some(before))
            .map(|stamp| (stamp, Arc::clone(&report)));
        Ok(report)
    }
}

/// Read the log of a session this process may resume, and keep what was read.
pub(crate) fn read(paths: &SessionPaths, id: &SessionId, probe: &ReadProbe) -> Result<Arc<ScanReport>, StoreError> {
    let mut candidate = Resumed {
        id: id.clone(),
        named: false,
        read: None,
    };
    let report = candidate.report(paths, probe)?;
    *resumed() = Some(candidate);
    Ok(report)
}

/// Say that this process loads `id`, appends to it and ends.
pub fn name(id: &SessionId) {
    let mut resumed = resumed();
    match resumed.as_mut().filter(|resumed| resumed.id == *id) {
        Some(resumed) => resumed.named = true,
        None => {
            *resumed = Some(Resumed {
                id: id.clone(),
                named: true,
                read: None,
            });
        }
    }
}

/// The validated log of the session this process resumes.
///
/// `None` for any other session, and for a log that is damaged or ends in an
/// incomplete record: those go through the writer's recovery.
/// # Errors
/// Returns path and I/O errors of reading the log.
pub fn scan(paths: &SessionPaths, id: &SessionId) -> Result<Option<Arc<ScanReport>>, StoreError> {
    let mut resumed = resumed();
    let Some(resumed) = resumed.as_mut().filter(|resumed| resumed.named && resumed.id == *id) else {
        return Ok(None);
    };
    let report = resumed.report(paths, &ReadProbe::default())?;
    Ok((report.damage.is_none() && report.torn_tail.is_empty() && !report.events.is_empty()).then_some(report))
}

/// Hand the kept report to the session's writer, the last step that needs it.
pub(crate) fn take(paths: &SessionPaths, id: &SessionId) -> Result<Option<Arc<ScanReport>>, StoreError> {
    let mut resumed = resumed();
    if resumed.as_ref().is_none_or(|resumed| resumed.id != *id) {
        return Ok(None);
    }
    let kept = resumed.take().and_then(|resumed| resumed.read);
    let current = Stamp::optional(&paths.events_log(id)?)?;
    Ok(kept
        .filter(|(stamp, _)| current.as_ref() == Some(stamp))
        .map(|(_, report)| report))
}
