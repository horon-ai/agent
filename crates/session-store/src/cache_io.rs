//! Private cache publication and per-reader observations of actual reads.
use crate::blobs::{Disk, checked_file, new_file};
use crate::{IoPoint, StoreError, sha256_hex};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Default, Debug)]
struct RecordedProbe {
    reads: Mutex<Vec<ReadReceipt>>,
    writes: Mutex<Vec<ReadReceipt>>,
    publications: Mutex<Vec<ReadReceipt>>,
}

/// Observes the store's reads, appends and derived publications.
///
/// A probe made with `Default` keeps one receipt per I/O call so a caller can
/// assert exactly what was read or written. That list only grows, so a probe
/// held by a long-lived writer must be [`ReadProbe::unrecorded`]: it keeps the
/// process-wide byte counters and stores no receipts.
#[derive(Clone, Debug)]
pub struct ReadProbe {
    recorded: Option<Arc<RecordedProbe>>,
}

impl Default for ReadProbe {
    fn default() -> Self {
        Self {
            recorded: Some(Arc::default()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadReceipt {
    pub path: std::path::PathBuf,
    pub offset: u64,
    pub bytes: usize,
}

impl ReadProbe {
    /// A probe that counts bytes but keeps no receipts, for a writer that lives
    /// as long as its session.
    pub fn unrecorded() -> Self {
        Self { recorded: None }
    }
    pub fn receipts(&self) -> Result<Vec<ReadReceipt>, StoreError> {
        let Some(recorded) = &self.recorded else {
            return Ok(Vec::new());
        };
        recorded
            .reads
            .lock()
            .map(|v| v.clone())
            .map_err(|_| crate::recovery::corrupt("read observation lock poisoned"))
    }
    pub fn writes(&self) -> Result<Vec<ReadReceipt>, StoreError> {
        let Some(recorded) = &self.recorded else {
            return Ok(Vec::new());
        };
        recorded
            .writes
            .lock()
            .map(|v| v.clone())
            .map_err(|_| crate::recovery::corrupt("write observation lock poisoned"))
    }

    /// Whole-file derived publications: cache, index, summary and catalog rows.
    ///
    /// Separate from [`Self::writes`] on purpose. `writes` is the original log's
    /// append stream, where every offset is the true file position; a derived
    /// publication replaces its file, so its bytes are reported here instead of
    /// being mixed into that append stream.
    pub fn publications(&self) -> Result<Vec<ReadReceipt>, StoreError> {
        let Some(recorded) = &self.recorded else {
            return Ok(Vec::new());
        };
        recorded
            .publications
            .lock()
            .map(|v| v.clone())
            .map_err(|_| crate::recovery::corrupt("publication observation lock poisoned"))
    }
    pub(crate) fn append(&self, file: &mut File, data: (&Path, &[u8])) -> Result<(), StoreError> {
        let (path, mut bytes) = data;
        while !bytes.is_empty() {
            let count = file.write(bytes)?;
            if count == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::WriteZero).into());
            }
            let end = file.stream_position()?;
            let written = u64::try_from(count).map_err(|_| crate::recovery::corrupt("write length"))?;
            self.record_write(path, end.saturating_sub(written), count)?;
            bytes = &bytes[count..];
        }
        Ok(())
    }

    /// Records bytes that a whole-file publication wrote at `offset`.
    ///
    /// Cache and catalog files are published by replacing the previous file, so
    /// their write cost is the published length, not a size delta. Callers report
    /// the write only after the publication succeeded.
    pub(crate) fn note_write(&self, path: &Path, offset: u64, bytes: usize) -> Result<(), StoreError> {
        horon_agent_perf_counters::record_io(0, 0, bytes as u64);
        let Some(recorded) = &self.recorded else {
            return Ok(());
        };
        recorded
            .publications
            .lock()
            .map_err(|_| crate::recovery::corrupt("publication observation lock poisoned"))?
            .push(ReadReceipt {
                path: path.to_path_buf(),
                offset,
                bytes,
            });
        Ok(())
    }

    fn record_write(&self, path: &Path, offset: u64, bytes: usize) -> Result<(), StoreError> {
        horon_agent_perf_counters::record_io(0, bytes as u64, 0);
        let Some(recorded) = &self.recorded else {
            return Ok(());
        };
        recorded
            .writes
            .lock()
            .map_err(|_| crate::recovery::corrupt("write observation lock poisoned"))?
            .push(ReadReceipt {
                path: path.to_path_buf(),
                offset,
                bytes,
            });
        Ok(())
    }
    pub(crate) fn file(&self, path: &Path) -> Result<ObservedFile, StoreError> {
        Ok(ObservedFile {
            file: checked_file(path, false)?,
            path: path.to_path_buf(),
            probe: self.clone(),
            offset: 0,
        })
    }
    pub(crate) fn read(&self, path: &Path) -> Result<Vec<u8>, StoreError> {
        let mut bytes = Vec::new();
        self.file(path)?.read_to_end(&mut bytes)?;
        Ok(bytes)
    }
    pub(crate) fn bounded(&self, path: &Path) -> Result<Vec<u8>, StoreError> {
        let limit =
            u64::try_from(crate::MAX_RECORD_BYTES).map_err(|_| crate::recovery::corrupt("cache size overflow"))?;
        let mut bytes = Vec::new();
        self.file(path)?.take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() > crate::MAX_RECORD_BYTES {
            return Err(StoreError::invalid_request(
                crate::StoreErrorCode::RecordTooLarge,
                "derived record exceeds bound",
            ));
        }
        Ok(bytes)
    }
}

pub(crate) struct ObservedFile {
    file: File,
    path: std::path::PathBuf,
    probe: ReadProbe,
    offset: u64,
}
impl Read for ObservedFile {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = self.file.read(buffer)?;
        horon_agent_perf_counters::record_io(count as u64, 0, 0);
        horon_agent_perf_counters::record_store_bytes_read(count as u64);
        if let Some(recorded) = &self.probe.recorded {
            recorded
                .reads
                .lock()
                .map_err(|_| std::io::Error::other("probe poisoned"))?
                .push(ReadReceipt {
                    path: self.path.clone(),
                    offset: self.offset,
                    bytes: count,
                });
        }
        self.offset = self.offset.saturating_add(u64::try_from(count).unwrap_or(u64::MAX));
        Ok(count)
    }
}
impl Seek for ObservedFile {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        self.offset = self.file.seek(position)?;
        Ok(self.offset)
    }
}

/// Host-local identity/epoch. A same-size rewrite changes mtime or ctime.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Stamp {
    device: u64,
    inode: u64,
    pub len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}
impl Stamp {
    pub fn optional(path: &Path) -> Result<Option<Self>, StoreError> {
        match fs::symlink_metadata(path) {
            Ok(_) => Self::read(path).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    pub fn read(path: &Path) -> Result<Self, StoreError> {
        // The stamp is read through the verified handle, so a path swap between
        // the open and the metadata call cannot report a different file.
        Ok(Self::of(&checked_file(path, false)?.metadata()?))
    }
    /// The stamp of a file whose handle was verified when it was opened.
    pub fn of(metadata: &fs::Metadata) -> Self {
        let stamp = horon_agent_platform::fs::file_stamp(metadata);
        Self {
            device: stamp.device,
            inode: stamp.inode,
            len: stamp.len,
            modified: stamp.modified,
            changed: stamp.changed,
        }
    }
    /// Whether `path` is still as `recorded`: the same file, untouched since, or
    /// absent when nothing was recorded.
    ///
    /// The recorded file was verified through its handle. A new owner, mode or
    /// link moves its change time, so nothing has to be opened again to see that
    /// it is still safe. Anything else is a `false`, and whoever then opens the
    /// path verifies it.
    pub fn holds(recorded: Option<&Self>, path: &Path) -> Result<bool, StoreError> {
        match fs::symlink_metadata(path) {
            Ok(metadata) => Ok(metadata.is_file() && recorded == Some(&Self::of(&metadata))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(recorded.is_none()),
            Err(e) => Err(e.into()),
        }
    }
    /// The stamp as text, which other files record to name the log they describe.
    ///
    /// The length and the nanoseconds have a fixed width, so the text of one file
    /// does not grow with a clock or a size that gains a digit: it is part of
    /// records with a byte budget.
    pub fn text(&self) -> String {
        format!(
            "{}:{}:{:012}:{}:{:09}:{}:{:09}",
            self.device, self.inode, self.len, self.modified.0, self.modified.1, self.changed.0, self.changed.1
        )
    }
    /// When the file was last written, as `(seconds, nanoseconds)`.
    pub fn written(&self) -> (i64, i64) {
        self.modified
    }
}

#[derive(Serialize, Deserialize)]
struct Checked<T> {
    digest: String,
    value: T,
}
pub(crate) fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>, StoreError> {
    let bytes = serde_json::to_vec(value).map_err(json_error)?;
    serde_json::to_vec(&Checked {
        digest: sha256_hex(&bytes),
        value,
    })
    .map_err(json_error)
}
pub(crate) fn decode<T: DeserializeOwned + Serialize>(bytes: &[u8]) -> Result<T, StoreError> {
    let checked: Checked<T> = serde_json::from_slice(bytes).map_err(json_error)?;
    if checked.digest != sha256_hex(&serde_json::to_vec(&checked.value).map_err(json_error)?) {
        return Err(crate::recovery::corrupt("derived cache checksum mismatch"));
    }
    Ok(checked.value)
}
/// Counts written bytes and drops them.
#[derive(Default)]
struct WireCounter {
    bytes: usize,
}

impl std::io::Write for WireCounter {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.bytes += buffer.len();
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn json_error(error: serde_json::Error) -> StoreError {
    StoreError::invalid_request(crate::StoreErrorCode::InvalidRecord, error.to_string())
}

/// Count the compact JSON representation without storing a copy of it.
pub(crate) fn json_len<T: ?Sized + Serialize>(value: &T) -> Result<usize, StoreError> {
    let mut count = WireCounter::default();
    serde_json::to_writer(&mut count, value).map_err(json_error)?;
    Ok(count.bytes)
}

pub(crate) fn dirty_present(paths: &crate::SessionPaths, id: Option<&crate::SessionId>) -> Result<bool, StoreError> {
    let directory = paths.root().join(".catalog.dirty");
    match fs::symlink_metadata(&directory) {
        Ok(metadata) => {
            // The owner-only mode is a Unix property; Windows keeps the marker
            // private through the agent home's inherited ACL, which the platform
            // check accounts for.
            if !horon_agent_platform::fs::is_private_dir(&metadata) {
                return Err(crate::blobs::unsafe_path(&directory));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    }
    match id {
        Some(id) => match checked_file(&directory.join(id.as_str()), false) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        },
        None => Ok(fs::read_dir(directory)?.next().transpose()?.is_some()),
    }
}

/// Publish a derived file that is rebuilt from the originals after a crash.
///
/// The bytes go to a temporary file and are renamed into place, so a reader
/// sees either the previous file or the new one. Nothing is flushed: a crash
/// may lose the rename, and the load that follows rebuilds from the originals
/// instead of trusting a half-written publication.
pub(crate) fn publish_derived(disk: &mut Disk, path: &Path, bytes: &[u8], probe: &ReadProbe) -> Result<(), StoreError> {
    let parent = path
        .parent()
        .ok_or_else(|| crate::recovery::corrupt("cache parent absent"))?;
    match fs::symlink_metadata(path) {
        Ok(_) => {
            checked_file(path, false)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let temp = parent.join(format!(".cache-{}.tmp", uuid::Uuid::new_v4()));
    let mut file = new_file(&temp)?;
    file.write_all(bytes)?;
    disk.hit(IoPoint::CacheStaged)?;
    fs::rename(&temp, path)?;
    disk.hit(IoPoint::CacheRenamed)?;
    probe.note_write(path, 0, bytes.len())
}

/// Extend a derived file, which was `length` bytes long, in place.
///
/// Whatever names the file carries its stamp, so a reader that meets the write
/// halfway, or a crash that leaves it so, does not take the file for a finished
/// one.
pub(crate) fn extend_derived(
    disk: &mut Disk,
    path: &Path,
    (length, bytes): (u64, &[u8]),
    probe: &ReadProbe,
) -> Result<(), StoreError> {
    let mut file = checked_file(path, true)?;
    file.seek(SeekFrom::Start(length))?;
    file.write_all(bytes)?;
    disk.hit(IoPoint::CacheStaged)?;
    probe.note_write(path, length, bytes.len())
}

/// Publish a file the originals cannot rebuild, so the rename itself is durable.
pub(crate) fn publish(disk: &mut Disk, path: &Path, bytes: &[u8], probe: &ReadProbe) -> Result<(), StoreError> {
    let parent = path
        .parent()
        .ok_or_else(|| crate::recovery::corrupt("cache parent absent"))?;
    match fs::symlink_metadata(path) {
        Ok(_) => {
            checked_file(path, false)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let temp = parent.join(format!(".cache-{}.tmp", uuid::Uuid::new_v4()));
    let mut file = new_file(&temp)?;
    file.write_all(bytes)?;
    disk.sync_file(&file, IoPoint::CacheFileSync)?;
    fs::rename(&temp, path)?;
    disk.hit(IoPoint::CacheRenamed)?;
    probe.note_write(path, 0, bytes.len())?;
    disk.sync_dir(parent, IoPoint::CacheDirectorySync)
}

/// Which file the event log of a session is: its [`Stamp`] as text, and its length.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogIdentity {
    pub stamp: String,
    pub length: u64,
}

impl LogIdentity {
    pub(crate) fn of(stamp: &Stamp) -> Self {
        Self {
            stamp: stamp.text(),
            length: stamp.len,
        }
    }

    /// Look at the log as it is now. `None` when there is none yet.
    ///
    /// While another thread confirms the log, Windows answers this only once the
    /// disk is done. After a commit, ask [`crate::BlockingWriter::log_identity`].
    /// # Errors
    /// Returns an unsafe path and an unreadable directory.
    pub fn read(paths: &crate::SessionPaths, id: &crate::SessionId) -> Result<Option<Self>, StoreError> {
        match fs::metadata(paths.events_log(id)?) {
            Ok(metadata) => Ok(Some(Self::of(&Stamp::of(&metadata)))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}
