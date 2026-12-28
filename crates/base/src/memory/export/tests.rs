//! Tests for the volume lifecycle: export/import, the fence, the key contract,
//! the central metadata client and the deletion step machine.
//!
//! Every test uses its own temporary volume; nothing here reads or writes
//! `HORON_HOME` or the operator's real home.

use super::VolumeLayout;
use super::archive::{self, ImportReport};
use super::control_plane::{
    ControlPlane, DeletionRequest, SnapshotDeletion, SnapshotQuery, SnapshotRecord, StepReport, VolumeDeletion,
    VolumeStateChange,
};
use super::delete::{self, JobState, STEPS};
use super::fence;
use super::key;
use super::manifest::{self, MANIFEST_FILE, Manifest};
use crate::memory::store::{MemoryWiki, SearchQuery};
use horon_agent_memory_types::MemoryCategory;
use horon_agent_memory_types::page::PageKind;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// A temporary volume root, removed on drop.
struct TempVolume {
    path: PathBuf,
}

impl TempVolume {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!("horon-volume-{label}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&path).expect("create the temp volume");
        Self { path }
    }

    fn layout(&self) -> VolumeLayout {
        VolumeLayout::for_home(&self.path)
    }
}

impl Drop for TempVolume {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.path) {
            eprintln!("warning: cannot clean up {}: {error}", self.path.display());
        }
    }
}

fn page(
    id: &str,
    kind: PageKind,
    category: MemoryCategory,
    title: &str,
    body: &str,
    seconds: i64,
) -> horon_agent_memory_types::MemoryPage {
    let page_id = horon_agent_memory_types::page::PageId::parse(id).expect("valid page id");
    let now = horon_agent_time::Timestamp::from_timestamp_millis(seconds * 1_000).expect("timestamp in range");
    horon_agent_memory_types::MemoryPage::draft(page_id, kind, category, title, body, now)
}

/// Write one preference page into the store of `layout`.
fn seed(layout: &VolumeLayout, id: &str, title: &str, body: &str, seconds: i64) {
    let mut wiki = MemoryWiki::open(layout.store_root()).expect("open the wiki");
    let mut page = page(
        id,
        PageKind::Preference,
        MemoryCategory::Preference,
        title,
        body,
        seconds,
    );
    page.project = None;
    wiki.write_page(&page).expect("write the page");
}

fn search_ids(layout: &VolumeLayout, text: &str) -> Vec<String> {
    let wiki = MemoryWiki::open(layout.store_root()).expect("open the wiki");
    wiki.search(&SearchQuery {
        text: text.to_string(),
        limit: Some(10),
        ..SearchQuery::default()
    })
    .expect("search")
    .hits
    .into_iter()
    .map(|hit| hit.page.id)
    .collect()
}

fn read_tar_entry(archive: &Path, name: &str) -> Option<Vec<u8>> {
    let file = std::fs::File::open(archive).expect("open the archive");
    let mut reader = tar::Archive::new(std::io::BufReader::new(file));
    for entry in reader.entries().expect("entries") {
        let mut entry = entry.expect("entry");
        let path = entry.path().expect("path").display().to_string();
        if path == name {
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut bytes).expect("read");
            return Some(bytes);
        }
    }
    None
}

/// Build a one-entry tar whose name the `tar` crate's builder would refuse.
///
/// The builder rejects `..` and absolute names at write time, so a test that
/// wants the *importer* to be the thing that refuses needs a header written
/// directly. The name goes into the 100-byte `name` field, the size is zero and
/// the checksum is recomputed over the changed bytes.
fn build_raw_name_tar(name: &str) -> Vec<u8> {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_size(0);
    header.set_mode(0o600);
    header.set_mtime(0);
    assert!(name.len() <= 100, "the raw name fits the header field");
    {
        let bytes = header.as_mut_bytes();
        bytes[..100].fill(0);
        bytes[..name.len()].copy_from_slice(name.as_bytes());
    }
    header.set_cksum();
    let mut out = Vec::new();
    out.extend_from_slice(header.as_bytes());
    // Two zero blocks end the archive.
    out.extend(std::iter::repeat_n(0u8, 1024));
    out
}

/// Build a tar with one hostile entry type.
fn build_typed_tar(entries: &[(&str, tar::EntryType, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (name, kind, bytes) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(*kind);
        header.set_size(bytes.len() as u64);
        header.set_mode(0o600);
        header.set_mtime(0);
        if *kind == tar::EntryType::Symlink {
            header.set_link_name("../escape").expect("set the link target");
        }
        header.set_cksum();
        builder
            .append_data(&mut header, *name, *bytes)
            .expect("append the tar entry");
    }
    builder.into_inner().expect("finish the tar")
}

fn write_archive(root: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(name);
    std::fs::write(&path, bytes).expect("write the archive");
    path
}

// ---------------------------------------------------------------------------
// Export and import
// ---------------------------------------------------------------------------

#[test]
fn an_exported_volume_imports_into_a_new_home_and_search_works() {
    let source = TempVolume::new("export-src");
    let layout = source.layout();
    seed(
        &layout,
        "mem_1",
        "아침 회의 선호",
        "아침 9시 이전 회의를 선호한다.",
        1_700_000_000,
    );
    seed(
        &layout,
        "mem_2",
        "빌드 잠금",
        "무거운 빌드는 build-lock으로 실행한다.",
        1_700_000_100,
    );

    let archive_path = source.path.join("export.tar");
    let report = archive::export(&layout, &archive_path).expect("export");
    assert_eq!(report.pages, 2);
    assert!(report.page_bytes > 0);
    assert!(report.store_revision >= 1, "the export records the revision it read");
    assert_eq!(
        std::fs::metadata(&archive_path).expect("archive exists").len(),
        report.archive_bytes
    );

    // The manifest is a table of contents for exactly the two pages, with the
    // encryption field the honest value.
    let manifest_bytes = read_tar_entry(&archive_path, MANIFEST_FILE).expect("manifest present");
    let manifest = Manifest::from_json(&manifest_bytes).expect("valid manifest");
    assert_eq!(manifest.version, manifest::FORMAT_VERSION);
    assert_eq!(manifest.pages, 2);
    assert_eq!(manifest.encryption, manifest::ENCRYPTION_NONE);
    assert_eq!(manifest.files.len(), 2);
    assert!(
        manifest.files.iter().all(|file| file.path.starts_with("wiki/")),
        "every page file is below the wiki prefix"
    );

    // Import into a brand new volume.
    let target = TempVolume::new("export-dst");
    let target_layout = target.layout();
    let imported: ImportReport = archive::import(&target_layout, &archive_path).expect("import");
    assert_eq!(imported.pages, 2);

    // Search works against the rebuilt index.
    assert_eq!(search_ids(&target_layout, "아침 회의"), vec!["mem_1"]);
    assert_eq!(search_ids(&target_layout, "빌드 잠금"), vec!["mem_2"]);
    let body = MemoryWiki::open(target_layout.store_root())
        .expect("open the imported wiki")
        .stored_body(&horon_agent_memory_types::page::PageId::parse("mem_2").expect("valid id"))
        .expect("read the body")
        .expect("the page is present");
    assert_eq!(body, "무거운 빌드는 build-lock으로 실행한다.");
}

#[test]
fn an_import_refuses_a_traversal_path() {
    let volume = TempVolume::new("import-traversal");
    let layout = volume.layout();
    let tar = build_raw_name_tar("../../../etc/passwd");
    let archive_path = write_archive(&volume.path, "evil.tar", &tar);
    let error = archive::import(&layout, &archive_path).expect_err("a traversal path is refused");
    assert!(
        error.to_string().contains("is not a page file"),
        "the refusal names the entry: {error}"
    );
}

#[test]
fn an_import_refuses_a_symlink_hardlink_or_device_entry() {
    for (label, kind) in [
        ("symlink", tar::EntryType::Symlink),
        ("hardlink", tar::EntryType::Link),
        ("device", tar::EntryType::Char),
        ("fifo", tar::EntryType::Fifo),
    ] {
        let volume = TempVolume::new(&format!("import-{label}"));
        let layout = volume.layout();
        let tar = build_typed_tar(&[("wiki/facts/x.md", kind, b"")]);
        let archive_path = write_archive(&volume.path, "evil.tar", &tar);
        let error = archive::import(&layout, &archive_path).expect_err("a non-regular entry is refused");
        assert!(
            error.to_string().contains("regular file"),
            "{label} is refused: {error}"
        );
    }
}

// ---------------------------------------------------------------------------
// Quiesce and the write fence
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// The key contract
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// The central metadata client: no memory content on the wire
// ---------------------------------------------------------------------------

/// A control plane that records every request it received, in order.
#[derive(Default)]
struct RecordingControlPlane {
    calls: RefCell<Vec<(String, String)>>,
    body_marker_hits: RefCell<Vec<String>>,
    snapshots: RefCell<Vec<SnapshotRecord>>,
    fail_on: RefCell<Option<String>>,
}

impl RecordingControlPlane {
    /// Plant a body marker; any request byte that contains it is recorded.
    fn with_marker(marker: &str) -> Self {
        let plane = Self::default();
        plane.body_marker_hits.borrow_mut().push(format!("__armed__{marker}"));
        plane
    }

    fn record(&self, operation: &str, body: &impl serde::Serialize) {
        let json = serde_json::to_string(body).expect("encode the request");
        let marker = self
            .body_marker_hits
            .borrow()
            .first()
            .filter(|armed| armed.starts_with("__armed__"))
            .map(|armed| armed.trim_start_matches("__armed__").to_string());
        if let Some(marker) = marker
            && json.contains(&marker)
        {
            self.body_marker_hits.borrow_mut().push(format!("{operation}:{json}"));
        }
        self.calls.borrow_mut().push((operation.to_string(), json));
    }

    fn fail(&self, operation: &str) {
        *self.fail_on.borrow_mut() = Some(operation.to_string());
    }

    fn maybe_fail(&self, operation: &str) -> anyhow::Result<()> {
        if self.fail_on.borrow().as_deref() == Some(operation) {
            return Err(anyhow::anyhow!("injected {operation} failure"));
        }
        Ok(())
    }

    fn marker_leak(&self) -> Vec<String> {
        self.body_marker_hits
            .borrow()
            .iter()
            .filter(|hit| !hit.starts_with("__armed__"))
            .cloned()
            .collect()
    }

    fn operations(&self) -> Vec<String> {
        self.calls
            .borrow()
            .iter()
            .map(|(operation, _)| operation.clone())
            .collect()
    }
}

impl ControlPlane for RecordingControlPlane {
    fn begin_deletion(&self, request: &DeletionRequest) -> anyhow::Result<String> {
        self.record("begin_deletion", request);
        self.maybe_fail("begin_deletion")?;
        Ok("job-1".to_string())
    }

    fn record_step(&self, report: &StepReport) -> anyhow::Result<()> {
        self.record("record_step", report);
        self.maybe_fail("record_step")
    }

    fn record_snapshot(&self, record: &SnapshotRecord) -> anyhow::Result<()> {
        self.record("record_snapshot", record);
        self.maybe_fail("record_snapshot")?;
        self.snapshots.borrow_mut().push(record.clone());
        Ok(())
    }

    fn list_snapshots(&self, query: &SnapshotQuery) -> anyhow::Result<Vec<SnapshotRecord>> {
        self.record("list_snapshots", query);
        self.maybe_fail("list_snapshots")?;
        Ok(self.snapshots.borrow().clone())
    }

    fn delete_snapshot(&self, deletion: &SnapshotDeletion) -> anyhow::Result<()> {
        self.record("delete_snapshot", deletion);
        self.maybe_fail("delete_snapshot")?;
        self.snapshots
            .borrow_mut()
            .retain(|snapshot| snapshot.provider_snapshot_id != deletion.provider_snapshot_id);
        Ok(())
    }

    fn delete_volume(&self, deletion: &VolumeDeletion) -> anyhow::Result<()> {
        self.record("delete_volume", deletion);
        self.maybe_fail("delete_volume")
    }

    fn mark_deleted(&self, change: &VolumeStateChange) -> anyhow::Result<()> {
        self.record("mark_deleted", change);
        self.maybe_fail("mark_deleted")
    }
}

#[test]
fn every_control_plane_request_excludes_the_page_body() {
    let volume = TempVolume::new("central-no-body");
    let layout = volume.layout();
    // A body marker that is unique and unmistakable.
    let marker = "ZZ-central-metadata-must-not-carry-this-body-42";
    seed(&layout, "mem_1", "Title", marker, 1_700_000_000);

    let plane = RecordingControlPlane::with_marker(marker);
    // The control plane holds one snapshot so the deletion exercises every call.
    plane.snapshots.borrow_mut().push(SnapshotRecord {
        provider_snapshot_id: "snap-1".to_string(),
        volume_id: "vol-1".to_string(),
        created_at: "2026-11-23T00:00:00Z".to_string(),
        expires_at: "2026-11-28T00:00:00Z".to_string(),
    });

    let report = delete::delete_user(&layout, &plane, "user-1").expect("delete_user runs");
    assert!(report.is_deleted(), "every step finished: {report:?}");
    assert_eq!(
        plane.marker_leak(),
        Vec::<String>::new(),
        "no request carried the page body"
    );

    // Every central operation was called, and each request is valid JSON of the
    // expected shape.
    let operations = plane.operations();
    for expected in [
        "begin_deletion",
        "record_step",
        "list_snapshots",
        "delete_snapshot",
        "delete_volume",
        "mark_deleted",
    ] {
        assert!(
            operations.iter().any(|operation| operation == expected),
            "the client made the {expected} call; it made {operations:?}"
        );
    }
    for (_, body) in plane.calls.borrow().iter() {
        let value: serde_json::Value = serde_json::from_str(body).expect("every request is JSON");
        let object = value.as_object().expect("every request is an object");
        for key in object.keys() {
            assert!(
                !matches!(
                    key.as_str(),
                    "body" | "content" | "text" | "title" | "tags" | "entities" | "path"
                ),
                "a request has no memory-content field, but carries `{key}`"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// delete_user: ordering, resumability and the early-deleted guard
// ---------------------------------------------------------------------------

#[test]
fn delete_user_finishes_every_step_before_reporting_deleted() {
    let volume = TempVolume::new("delete-order");
    let layout = volume.layout();
    seed(&layout, "mem_1", "Page", "body", 1_700_000_000);
    key::create_key(&layout, "key-1", "aes-256-gcm-envelope").expect("create the key");
    let plane = RecordingControlPlane::default();
    plane.snapshots.borrow_mut().push(SnapshotRecord {
        provider_snapshot_id: "snap-1".to_string(),
        volume_id: volume
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("vol")
            .to_string(),
        created_at: "2026-11-23T00:00:00Z".to_string(),
        expires_at: "2026-11-28T00:00:00Z".to_string(),
    });

    let report = delete::delete_user(&layout, &plane, "user-1").expect("delete_user");
    assert_eq!(report.state, JobState::Deleted);
    assert_eq!(report.steps_done, STEPS.to_vec());
    assert!(report.remaining.is_empty());
    assert!(report.failed_step.is_none());

    // The local record proves the deletion happened and holds every step.
    let job = delete::read_job(&layout).expect("read the job").expect("a job exists");
    assert_eq!(job.state(), JobState::Deleted);
    assert!(job.completed_at.is_some());
    assert_eq!(job.done(), STEPS.to_vec());

    // The store is fenced, the key is revoked and the pages are gone.
    assert!(fence::is_fenced(&layout.store_root()).expect("read the fence"));
    let record = key::read_key(&layout)
        .expect("read the key")
        .expect("a key record exists");
    assert!(record.is_revoked());
    assert!(!layout.store_root().join("wiki").exists(), "the page files are gone");

    // The central row reads deleted only after the provider calls.
    let operations = plane.operations();
    let mark = operations
        .iter()
        .position(|operation| operation == "mark_deleted")
        .expect("mark_deleted was called");
    let volume_delete = operations
        .iter()
        .position(|operation| operation == "delete_volume")
        .expect("delete_volume was called");
    let snapshot_delete = operations
        .iter()
        .position(|operation| operation == "delete_snapshot")
        .expect("delete_snapshot was called");
    assert!(snapshot_delete < volume_delete, "snapshots go before the volume");
    assert!(volume_delete < mark, "the row is marked deleted last");
}

#[test]
fn a_failed_step_stays_retryable_and_never_reports_deleted() {
    let volume = TempVolume::new("delete-retry");
    let layout = volume.layout();
    seed(&layout, "mem_1", "Page", "body", 1_700_000_000);
    key::create_key(&layout, "key-1", "aes-256-gcm-envelope").expect("create the key");

    let plane = RecordingControlPlane::default();
    plane.fail("delete_volume");
    let report = delete::delete_user(&layout, &plane, "user-1").expect("delete_user runs");
    assert_eq!(report.state, JobState::Deleting);
    assert_eq!(report.failed_step.as_deref(), Some("volume_delete"));
    assert!(!report.is_deleted());
    assert_eq!(report.remaining, vec!["volume_delete", "mark_deleted"]);
    assert!(
        report
            .failure
            .as_deref()
            .is_some_and(|failure| failure.contains("injected")),
        "the report names the failure: {report:?}"
    );

    // The record agrees, and the completed steps did not repeat on retry.
    let job = delete::read_job(&layout).expect("read the job").expect("a job exists");
    assert_eq!(job.state(), JobState::Deleting);
    assert!(job.completed_at.is_none());
    assert!(job.is_done("write_stop"));
    assert!(job.is_done("key_revoke"));
    assert!(!job.is_done("volume_delete"));

    // A retry with the failure cleared finishes, and does not repeat the
    // provider calls the earlier run already made.
    *plane.fail_on.borrow_mut() = None;
    plane.calls.borrow_mut().clear();
    let report = delete::delete_user(&layout, &plane, "user-1").expect("retry");
    assert!(report.is_deleted(), "the retry finished: {report:?}");
    let operations = plane.operations();
    assert!(
        !operations.iter().any(|operation| operation == "begin_deletion"),
        "the retry resumes the recorded job instead of opening a new one: {operations:?}"
    );
    assert!(
        operations.iter().any(|operation| operation == "delete_volume"),
        "the retry ran the failed step: {operations:?}"
    );
    assert!(
        !operations.iter().any(|operation| operation == "delete_snapshot"),
        "the retry skipped the already-finished snapshot step: {operations:?}"
    );
}

// ---------------------------------------------------------------------------
// Partial page deletion leaves no trace
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// The volume layout
// ---------------------------------------------------------------------------

#[test]
fn volume_export_refuses_fifo_without_overwriting_and_sync_handles_relative_filename() {
    let source = TempVolume::new("export-fifo");
    let layout = source.layout();
    seed(&layout, "mem_fifo", "FIFO 테스트", "내용", 1_700_000_000);

    // Relative bare filename parent sync must flush "." instead of failing on "".
    horon_agent_platform::fs::sync_parent_directory(Path::new("bare-relative-backup.tar"))
        .expect("sync_parent_directory must accept bare relative filenames");

    let fifo = source.path.join("out.fifo");
    if std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|status| status.success() && fifo.exists())
    {
        let err = archive::export(&layout, &fifo).expect_err("FIFO export target must be refused");
        assert!(err.to_string().contains("not a regular file"), "{err}");
        assert!(
            !std::fs::symlink_metadata(&fifo).expect("FIFO still present").is_file(),
            "FIFO must not be replaced by a regular file"
        );
    }
}

#[test]
fn resume_refuses_during_deletion_or_revoked_key_and_delete_retry_rewipes_tampered_fence() {
    let dir = TempVolume::new("resume-during-delete");
    let layout = dir.layout();
    seed(&layout, "페이지_삭제", "삭제 대상", "본문", 1_700_000_000);

    let plane = RecordingControlPlane::default();
    plane.snapshots.borrow_mut().push(SnapshotRecord {
        provider_snapshot_id: "snap-r7".into(),
        volume_id: layout
            .home()
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string(),
        created_at: "2026-12-28T00:00:00Z".into(),
        expires_at: "2027-01-01T00:00:00Z".into(),
    });
    *plane.fail_on.borrow_mut() = Some("delete_snapshot".to_string());

    let first = delete::delete_user(&layout, &plane, "user-del").expect("first delete attempt");
    assert_eq!(first.state, JobState::Deleting);
    assert_eq!(first.failed_step.as_deref(), Some("snapshot_delete"));

    let err = fence::resume(&layout).expect_err("resume must refuse during an active deletion job");
    assert!(err.to_string().contains("deleting"), "{err}");
    assert!(fence::is_fenced(&layout.store_root()).expect("fence check"));

    // Even if an operator manually removed the fence file and wrote a page
    // during the outage, retrying delete_user must re-fence and wipe it.
    std::fs::remove_file(layout.fence_path()).expect("simulate manual fence removal");
    seed(&layout, "페이지_누출", "누출 테스트", "남으면 안됨", 1_700_000_010);

    *plane.fail_on.borrow_mut() = None;
    let second = delete::delete_user(&layout, &plane, "user-del").expect("retry delete");
    assert!(second.is_deleted(), "{second:?}");
    assert!(fence::is_fenced(&layout.store_root()).expect("fence restored"));
    assert!(
        !layout.store_root().join("wiki").exists(),
        "wiki directory must not survive a completed deletion"
    );

    let err_after = fence::resume(&layout).expect_err("resume must also refuse after deletion completes");
    assert!(err_after.to_string().contains("deleted"), "{err_after}");

    // Even after the job is already `deleted`, re-running delete_user after an
    // external fence tamper must re-fence and wipe any rogue files written in the gap.
    std::fs::remove_file(layout.fence_path()).expect("simulate post-delete fence removal");
    seed(&layout, "페이지_사후누출", "사후 누출", "남으면 안됨", 1_700_000_020);
    let third = delete::delete_user(&layout, &plane, "user-del").expect("idempotent delete after tamper");
    assert!(third.is_deleted(), "{third:?}");
    assert!(fence::is_fenced(&layout.store_root()).expect("fence re-established"));
    assert!(
        !layout.store_root().join("wiki").exists(),
        "rogue wiki directory written after delete must be wiped on re-run"
    );

    // Independently, a volume whose key was revoked without a deletion job must
    // also refuse resume.
    let revoked_dir = TempVolume::new("resume-revoked-key");
    let revoked_layout = revoked_dir.layout();
    seed(&revoked_layout, "mem_k", "키 취소", "본문", 1_700_000_000);
    key::create_key(&revoked_layout, "key-r7", "aes-256-gcm").expect("create key");
    fence::quiesce(&revoked_layout).expect("quiesce");
    key::revoke_key(&revoked_layout).expect("revoke key");
    let err_key = fence::resume(&revoked_layout).expect_err("resume must refuse on revoked key");
    assert!(err_key.to_string().contains("revoked"), "{err_key}");
}
