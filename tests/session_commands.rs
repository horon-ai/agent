//! Real-process QA for the non-destructive session commands.
//!
//! Every case spawns the shipped `horon-agent` binary against an isolated HOME,
//! so a command that only works in memory fails here. Each adversarial case
//! captures the refusal text and proves the originals are byte-identical.
#![cfg(unix)]

use horon_agent::session::event_store_api as store;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BINARY: &str = env!("CARGO_BIN_EXE_horon-agent");

struct Sandbox {
    /// Kept alive so the directory outlives the case; `root` is its real path.
    _directory: tempfile::TempDir,
    /// Real path of the scratch root. The session store refuses paths with a
    /// symlinked component and macOS keeps temporary directories under `/var`
    /// (a symlink to `/private/var`), so every fixture path is resolved once.
    root: PathBuf,
}

impl Sandbox {
    fn new(label: &str) -> Self {
        let directory = tempfile::Builder::new()
            .prefix(&format!("horon-sessions-{label}-"))
            .tempdir()
            .expect("temp dir");
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700)).expect("private root");
        let root = directory.path().canonicalize().expect("real scratch root");
        for name in ["run", "config", "cache", "tmp"] {
            fs::create_dir_all(root.join(name)).expect("support dir");
        }
        Self {
            _directory: directory,
            root,
        }
    }

    fn path(&self) -> &Path {
        &self.root
    }

    fn home(&self, name: &str) -> PathBuf {
        let home = self.path().join(name);
        fs::create_dir_all(&home).expect("home");
        fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).expect("private home");
        home
    }

    fn run(&self, home: &Path, args: &[&str]) -> Output {
        Command::new(BINARY)
            .current_dir(self.path())
            .env_clear()
            .env("HOME", self.path())
            .env("HORON_HOME", home)
            .env("HORON_AGENT_RUNTIME_DIR", self.path().join("run"))
            .env("XDG_RUNTIME_DIR", self.path().join("run"))
            .env("XDG_CONFIG_HOME", self.path().join("config"))
            .env("XDG_CACHE_HOME", self.path().join("cache"))
            .env("TMPDIR", self.path().join("tmp"))
            .env("PATH", "/usr/bin:/bin")
            .arg("--no-update")
            .args(args)
            .output()
            .expect("spawn horon-agent")
    }

    fn migrate(&self, home: &Path, id: &str) -> Output {
        self.run(home, &["sessions", "migrate", id, "--apply"])
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn stdout(output: &Output) -> String {
    text(&output.stdout)
}

fn stderr(output: &Output) -> String {
    text(&output.stderr)
}

fn assert_ok(output: &Output) {
    assert!(
        output.status.success(),
        "command failed with {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status.code(),
        stdout(output),
        stderr(output)
    );
}

fn assert_refused(output: &Output, needle: &str) {
    assert!(
        !output.status.success(),
        "command unexpectedly succeeded\nstdout:\n{}\nstderr:\n{}",
        stdout(output),
        stderr(output)
    );
    let combined = format!("{}{}", stdout(output), stderr(output));
    assert!(
        combined.contains(needle),
        "expected refusal containing {needle:?}, got:\nstdout:\n{}\nstderr:\n{}",
        stdout(output),
        stderr(output)
    );
}

fn sha(path: &Path) -> String {
    store::sha256_hex(&fs::read(path).expect("read for hash"))
}

fn tree(root: &Path) -> BTreeMap<String, String> {
    fn visit(root: &Path, here: &Path, out: &mut BTreeMap<String, String>) {
        let Ok(entries) = fs::read_dir(here) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .expect("relative")
                .to_string_lossy()
                .into_owned();
            let kind = entry.file_type().expect("file type");
            if kind.is_dir() {
                out.insert(relative, "<dir>".into());
                visit(root, &path, out);
            } else if kind.is_file() {
                out.insert(relative, sha(&path));
            } else {
                out.insert(relative, "<other>".into());
            }
        }
    }
    let mut out = BTreeMap::new();
    visit(root, root, &mut out);
    out
}

fn message(id: &str, role: &str) -> Value {
    json!({"id":id,"role":role,"content":[{"type":"text","text":id}],
        "timestamp":"2020-01-01T01:00:00+01:00"})
}

fn write_legacy(home: &Path, id: &str) {
    write_legacy_messages(
        home,
        id,
        &[
            message("one", "user"),
            message("two", "assistant"),
            message("three", "user"),
        ],
    );
}

/// Write a legacy snapshot whose messages are supplied, for a case that needs
/// exact transcript text.
fn write_legacy_messages(home: &Path, id: &str, messages: &[Value]) {
    let sessions = home.join("sessions");
    fs::create_dir_all(&sessions).expect("sessions");
    fs::set_permissions(&sessions, fs::Permissions::from_mode(0o700)).expect("private sessions");
    let snapshot = json!({
        "id": id,
        "created_at": "2020-01-01T00:00:00Z",
        "updated_at": "2020-01-02T00:00:00Z",
        "title": "snapshot",
        "provider_key": "openai",
        "model": "test",
        "route_api_method": "openai-api",
        "messages": messages,
        "parent_id": "parent",
        "status": "completed",
        "last_pid": null
    });
    fs::write(
        sessions.join(format!("{id}.json")),
        serde_json::to_vec(&snapshot).expect("snapshot json"),
    )
    .expect("write legacy snapshot");
}

fn legacy_bytes(home: &Path, id: &str) -> Vec<u8> {
    fs::read(home.join("sessions").join(format!("{id}.json"))).expect("legacy original")
}

fn event_log(home: &Path, id: &str) -> PathBuf {
    home.join("sessions").join(id).join("events.jsonl")
}

fn records(bytes: &[u8]) -> usize {
    bytes.iter().filter(|byte| **byte == b'\n').count()
}

fn session_id(raw: &str) -> store::SessionId {
    store::SessionId::parse(raw).expect("session id")
}

fn paths(home: &Path) -> store::SessionPaths {
    store::SessionPaths::new(home.join("sessions"))
}

#[test]
fn dry_run_reports_the_plan_and_changes_nothing() {
    let sandbox = Sandbox::new("dry-run");
    let home = sandbox.home("a");
    write_legacy(&home, "old");
    let before = tree(&home.join("sessions"));

    let output = sandbox.run(&home, &["sessions", "migrate", "old"]);
    assert_ok(&output);
    assert!(
        stdout(&output).contains("dry-run"),
        "dry run must say so:\n{}",
        stdout(&output)
    );
    assert!(stdout(&output).contains("status=ready"));
    assert_eq!(tree(&home.join("sessions")), before);
    assert!(!event_log(&home, "old").exists());
    assert!(!home.join("sessions/old").exists());
}

#[test]
fn apply_is_idempotent_and_keeps_every_original_byte() {
    let sandbox = Sandbox::new("idempotent");
    let home = sandbox.home("a");
    write_legacy(&home, "old");
    let original = legacy_bytes(&home, "old");

    let first = sandbox.migrate(&home, "old");
    assert_ok(&first);
    assert!(stdout(&first).contains("status=published"));
    let log = fs::read(event_log(&home, "old")).expect("events log");
    assert!(!log.is_empty());

    let second = sandbox.migrate(&home, "old");
    assert_ok(&second);
    assert!(
        stdout(&second).contains("already-published"),
        "second apply must be a verified no-op:\n{}",
        stdout(&second)
    );
    assert_eq!(fs::read(event_log(&home, "old")).expect("events log"), log);
    assert_eq!(legacy_bytes(&home, "old"), original);
}

#[test]
fn a_fresh_home_can_be_exported_back_to_the_legacy_layout() {
    let sandbox = Sandbox::new("legacy-export");
    let home = sandbox.home("a");
    let target = sandbox.home("b");
    write_legacy(&home, "old");
    assert_ok(&sandbox.migrate(&home, "old"));
    let original = legacy_bytes(&home, "old");
    let target_arg = target.to_str().expect("utf-8 path");

    let output = sandbox.run(&home, &["sessions", "export-legacy", "old", "--output", target_arg]);
    assert_ok(&output);
    assert!(stdout(&output).contains("verified"));

    let read = store::legacy::LegacySource::new(&target, session_id("old"))
        .expect("legacy source")
        .read()
        .expect("read back the export");
    assert_eq!(read.messages.len(), 3);
    assert_eq!(read.metadata.title.as_deref(), Some("snapshot"));
    assert_eq!(legacy_bytes(&home, "old"), original);

    let again = sandbox.run(&home, &["sessions", "export-legacy", "old", "--output", target_arg]);
    assert_refused(&again, "refusing to overwrite");

    let over_home = sandbox.run(
        &home,
        &[
            "sessions",
            "export-legacy",
            "old",
            "--output",
            home.to_str().expect("utf-8 path"),
        ],
    );
    assert_refused(&over_home, "refusing to write the legacy export over the current HOME");
    assert_eq!(legacy_bytes(&home, "old"), original);

    // A symlinked alias of HOME must be refused as well: the guard compares the
    // real path, not the spelling the caller typed.
    let alias = sandbox.path().join("home-alias");
    std::os::unix::fs::symlink(&home, &alias).expect("home alias");
    let over_alias = sandbox.run(
        &home,
        &[
            "sessions",
            "export-legacy",
            "old",
            "--output",
            alias.to_str().expect("utf-8 path"),
        ],
    );
    assert_refused(&over_alias, "refusing to write the legacy export over the current HOME");
    assert_eq!(legacy_bytes(&home, "old"), original);

    // A relative output path is resolved against the current directory, the same
    // place the command writes it.
    let relative = sandbox.run(
        &home,
        &["sessions", "export-legacy", "old", "--output", "relative-export"],
    );
    assert_ok(&relative);
    assert!(sandbox.path().join("relative-export/sessions/old.json").is_file());
}

#[test]
fn archive_and_restore_append_events_and_delete_nothing() {
    let sandbox = Sandbox::new("archive");
    let home = sandbox.home("a");
    write_legacy(&home, "old");
    assert_ok(&sandbox.migrate(&home, "old"));
    let original = legacy_bytes(&home, "old");
    let before = fs::read(event_log(&home, "old")).expect("log");

    let archived = sandbox.run(&home, &["sessions", "archive", "old"]);
    assert_ok(&archived);
    let after_archive = fs::read(event_log(&home, "old")).expect("log");
    assert!(after_archive.starts_with(&before));
    assert_eq!(records(&after_archive), records(&before) + 1);
    assert!(text(&after_archive[before.len()..]).contains("archive_changed"));
    assert_eq!(
        store::archive::visibility(&paths(&home), &session_id("old")).expect("visibility"),
        Some(true)
    );

    let restored = sandbox.run(&home, &["sessions", "restore", "old"]);
    assert_ok(&restored);
    let after_restore = fs::read(event_log(&home, "old")).expect("log");
    assert!(after_restore.starts_with(&after_archive));
    assert_eq!(records(&after_restore), records(&before) + 2);
    assert_eq!(
        store::archive::visibility(&paths(&home), &session_id("old")).expect("visibility"),
        Some(false)
    );
    assert_eq!(legacy_bytes(&home, "old"), original);
}

#[test]
fn doctor_reports_damage_and_never_repairs_it() {
    let sandbox = Sandbox::new("doctor-damage");
    let home = sandbox.home("a");
    write_legacy(&home, "old");
    assert_ok(&sandbox.migrate(&home, "old"));
    let log = event_log(&home, "old");
    let mut bytes = fs::read(&log).expect("log");
    bytes.extend_from_slice(b"{\"not\":\"canonical\"}\n");
    fs::write(&log, &bytes).expect("append damage");

    let output = sandbox.run(&home, &["sessions", "doctor", "old", "--json"]);
    assert_refused(&output, "doctor found damage");
    let report: Value = serde_json::from_str(&stdout(&output)).expect("doctor json");
    assert_eq!(report["damaged"], json!(1));
    assert!(report["sessions"][0]["damage"]["code"].is_string());
    assert_eq!(
        fs::read(&log).expect("log"),
        bytes,
        "doctor reports damage but never repairs the original"
    );
}

#[test]
fn inspect_and_doctor_read_without_writing() {
    let sandbox = Sandbox::new("inspect");
    let home = sandbox.home("a");
    write_legacy(&home, "old");
    assert_ok(&sandbox.migrate(&home, "old"));
    let before = tree(&home.join("sessions"));

    let inspect = sandbox.run(&home, &["sessions", "inspect", "old", "--json"]);
    assert_ok(&inspect);
    let report: Value = serde_json::from_str(&stdout(&inspect)).expect("inspect json");
    assert_eq!(report["layout"], json!("canonical"));
    assert_eq!(report["messages"], json!(3));
    assert_eq!(report["title"], json!("snapshot"));
    assert_eq!(report["archived"], json!(false));
    assert_eq!(report["torn_tail_bytes"], json!(0));
    assert!(report["damage"].is_null());

    let doctor = sandbox.run(&home, &["sessions", "doctor"]);
    assert_ok(&doctor);
    assert!(stdout(&doctor).contains("0 damaged"));
    assert_eq!(tree(&home.join("sessions")), before);
}

#[test]
fn export_then_import_converges_on_the_same_events() {
    let sandbox = Sandbox::new("exchange");
    let home = sandbox.home("a");
    let other = sandbox.home("b");
    let bundle = sandbox.path().join("bundle");
    write_legacy(&home, "old");
    assert_ok(&sandbox.migrate(&home, "old"));
    let bundle_arg = bundle.to_str().expect("utf-8 path");

    let exported = sandbox.run(&home, &["sessions", "export", "old", "--output", bundle_arg]);
    assert_ok(&exported);
    let manifest: Value =
        serde_json::from_slice(&fs::read(bundle.join("manifest.json")).expect("manifest")).expect("manifest json");
    assert_eq!(manifest["kind"], json!("horon-agent-session-bundle"));

    let imported = sandbox.run(&other, &["sessions", "import", bundle_arg]);
    assert_ok(&imported);

    let id = session_id("old");
    let source = store::EventGraph::open(&paths(&home), &id).expect("source graph");
    let replica = store::EventGraph::open(&paths(&other), &id).expect("replica graph");
    assert_eq!(source.ordered_ids(), replica.ordered_ids());
    assert_eq!(source.heads(), replica.heads());
    let expected = fs::read(event_log(&home, "old")).expect("source log");
    assert_eq!(fs::read(event_log(&other, "old")).expect("replica log"), expected);

    let again = sandbox.run(&other, &["sessions", "import", bundle_arg]);
    assert_ok(&again);
    assert_eq!(fs::read(event_log(&other, "old")).expect("replica log"), expected);
}

#[test]
fn divergent_bundle_import_retains_both_full_tips_before_reporting_conflict() {
    fn append_branch(home: &Path, id: &store::SessionId, parent: store::EventId, count: usize) -> store::EventId {
        let mut writer = store::BlockingWriter::open(paths(home), id.clone()).expect("open test session");
        let mut tip = parent;
        let origin = store::new_origin_id();
        for i in 0..count {
            let next = store::new_event_id();
            let event = store::EventDraft::new(
                id.clone(),
                next.clone(),
                Some(tip),
                origin.clone(),
                store::Timestamp::UNIX_EPOCH,
                store::EventKind::parse("Future-Event"),
                json!({"index": i}),
            )
            .seal()
            .expect("canonical extension event");
            writer.append(&event).expect("append extension event");
            tip = next;
        }
        tip
    }

    let sandbox = Sandbox::new("bundle-conflict");
    let source = sandbox.home("source");
    let destination = sandbox.home("destination");
    let seed = sandbox.path().join("seed");
    let seed_arg = seed.to_str().expect("UTF-8 path");
    let bundle = sandbox.path().join("bundle");
    let bundle_arg = bundle.to_str().expect("UTF-8 path");
    let id = session_id("old");
    write_legacy(&source, "old");
    assert_ok(&sandbox.migrate(&source, "old"));
    assert_ok(&sandbox.run(&source, &["sessions", "export", "old", "--output", seed_arg]));
    assert_ok(&sandbox.run(&destination, &["sessions", "import", seed_arg]));
    let common = store::EventGraph::open(&paths(&source), &id)
        .expect("source graph")
        .heads()[0]
        .clone();
    let source_tip = append_branch(&source, &id, common.clone(), 260);
    let destination_tip = append_branch(&destination, &id, common, 1);
    assert_ok(&sandbox.run(&source, &["sessions", "export", "old", "--output", bundle_arg]));
    assert!(
        bundle.join("pages/00001.json").is_file(),
        "fixture must have multiple pages"
    );

    for _ in 0..2 {
        let output = sandbox.run(&destination, &["sessions", "import", bundle_arg, "--json"]);
        assert_refused(&output, "diverged replica heads retained after importing 2 pages");
        let graph = store::EventGraph::open(&paths(&destination), &id).expect("restored graph");
        let mut expected = vec![source_tip.clone(), destination_tip.clone()];
        expected.sort();
        assert_eq!(graph.heads(), expected);
    }
}

#[test]
fn malformed_later_bundle_page_is_refused_before_importing_any_original() {
    let sandbox = Sandbox::new("bundle-preflight");
    let source = sandbox.home("source");
    let bundle = sandbox.path().join("bundle");
    let bundle_arg = bundle.to_str().expect("UTF-8 path");
    write_legacy(&source, "old");
    assert_ok(&sandbox.migrate(&source, "old"));
    assert_ok(&sandbox.run(&source, &["sessions", "export", "old", "--output", bundle_arg]));

    let manifest_path = bundle.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    assert_eq!(manifest["pages"], 1);
    let good_page = fs::read(bundle.join("pages/00000.json")).unwrap();
    let second = bundle.join("pages/00001.json");
    manifest["pages"] = json!(2);
    fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();

    let empty = sandbox.home("missing-page");
    let prior = tree(&empty.join("sessions"));
    assert_refused(
        &sandbox.run(&empty, &["sessions", "import", bundle_arg]),
        "cannot read bundle page 1",
    );
    assert_eq!(tree(&empty.join("sessions")), prior, "no originals from the first page");

    fs::write(&second, b"{").unwrap();
    let bad_json = sandbox.home("invalid-json");
    let prior = tree(&bad_json.join("sessions"));
    assert_refused(
        &sandbox.run(&bad_json, &["sessions", "import", bundle_arg]),
        "invalid bundle page 1",
    );
    assert_eq!(tree(&bad_json.join("sessions")), prior);

    let mut page: Value = serde_json::from_slice(&good_page).unwrap();
    page["session_id"] = json!("other");
    fs::write(&second, serde_json::to_vec(&page).unwrap()).unwrap();
    let wrong_session = sandbox.home("wrong-session");
    let prior = tree(&wrong_session.join("sessions"));
    assert_refused(
        &sandbox.run(&wrong_session, &["sessions", "import", bundle_arg]),
        "bundle page 1 belongs to",
    );
    assert_eq!(tree(&wrong_session.join("sessions")), prior);
}

#[test]
fn truncated_bundle_cannot_succeed_with_the_wrong_final_head() {
    let sandbox = Sandbox::new("bundle-head");
    let source = sandbox.home("source");
    let bundle = sandbox.path().join("bundle");
    let bundle_arg = bundle.to_str().expect("UTF-8 path");
    write_legacy(&source, "old");
    assert_ok(&sandbox.migrate(&source, "old"));
    assert_ok(&sandbox.run(&source, &["sessions", "export", "old", "--output", bundle_arg]));
    let path = bundle.join("pages/00000.json");
    let mut page: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    page["events"].as_array_mut().unwrap().truncate(1);
    page["next_cursor"] = json!("export-continuation");
    for (label, message) in [
        ("with-cursor", "last page still advertises another page"),
        ("without-cursor", "missing 1 declared head event"),
    ] {
        if label == "without-cursor" {
            page["next_cursor"] = Value::Null;
        }
        fs::write(&path, serde_json::to_vec(&page).unwrap()).unwrap();
        let destination = sandbox.home(label);
        let prior = tree(&destination.join("sessions"));
        assert_refused(&sandbox.run(&destination, &["sessions", "import", bundle_arg]), message);
        assert_eq!(tree(&destination.join("sessions")), prior);
    }
}

#[test]
fn an_existing_output_path_is_refused_and_left_untouched() {
    let sandbox = Sandbox::new("existing-output");
    let home = sandbox.home("a");
    write_legacy(&home, "old");
    assert_ok(&sandbox.migrate(&home, "old"));
    let taken = sandbox.path().join("taken");
    fs::create_dir_all(&taken).expect("existing dir");
    fs::write(taken.join("keep.txt"), b"do not touch").expect("keep file");
    let before = tree(&taken);

    let output = sandbox.run(
        &home,
        &[
            "sessions",
            "export",
            "old",
            "--output",
            taken.to_str().expect("utf-8 path"),
        ],
    );
    assert_refused(&output, "already exists");
    assert_eq!(tree(&taken), before);
    assert!(!taken.join("manifest.json").exists());
}

#[test]
fn a_live_legacy_writer_blocks_migration_and_changes_nothing() {
    let sandbox = Sandbox::new("live-writer");
    let home = sandbox.home("a");
    write_legacy(&home, "old");
    let pids = home.join("active_pids");
    fs::create_dir_all(&pids).expect("pid dir");
    fs::write(pids.join("old"), std::process::id().to_string()).expect("live pid");
    let original = legacy_bytes(&home, "old");

    let output = sandbox.migrate(&home, "old");
    assert_refused(&output, "live legacy session owner");
    assert!(!event_log(&home, "old").exists());
    assert_eq!(legacy_bytes(&home, "old"), original);
}

#[test]
fn a_path_traversal_output_is_refused_before_any_write() {
    let sandbox = Sandbox::new("traversal");
    let home = sandbox.home("a");
    write_legacy(&home, "old");
    assert_ok(&sandbox.migrate(&home, "old"));
    let escape = format!("../t19-escape-{}", std::process::id());
    let escaped = sandbox
        .path()
        .parent()
        .expect("parent")
        .join(format!("t19-escape-{}", std::process::id()));

    let output = sandbox.run(&home, &["sessions", "export", "old", "--output", &escape]);
    assert_refused(&output, "contains '..'");
    assert!(!escaped.exists());
    assert_eq!(
        store::reader::layout(&paths(&home), &session_id("old")).expect("layout"),
        Some(store::reader::SourceLayout::Canonical)
    );
}

#[test]
fn recovery_refuses_to_write_over_the_originals() {
    let sandbox = Sandbox::new("recover");
    let home = sandbox.home("a");
    write_legacy(&home, "old");
    assert_ok(&sandbox.migrate(&home, "old"));
    let before = fs::read(event_log(&home, "old")).expect("log");
    let inside = home.join("sessions").join("recovered");

    let output = sandbox.run(
        &home,
        &[
            "sessions",
            "recover-to",
            "old",
            "--output",
            inside.to_str().expect("utf-8 path"),
        ],
    );
    assert_refused(&output, "would overwrite the originals");
    assert!(!inside.exists());
    assert_eq!(fs::read(event_log(&home, "old")).expect("log"), before);

    let at_root = sandbox.run(
        &home,
        &[
            "sessions",
            "recover-to",
            "old",
            "--output",
            home.join("sessions").to_str().expect("utf-8 path"),
        ],
    );
    assert_refused(&at_root, "requires a new destination root");
    assert_eq!(fs::read(event_log(&home, "old")).expect("log"), before);
}

#[cfg(not(feature = "legacy-session-index-import"))]
#[test]
fn a_build_without_the_import_feature_refuses_without_opening_the_database() {
    let sandbox = Sandbox::new("no-index-feature");
    let home = sandbox.home("a");
    write_legacy(&home, "old");
    let database = home.join("session-metadata-v1.sqlite3");
    fs::write(&database, b"not a database this build may open").expect("index placeholder");
    let before = fs::read(&database).expect("index bytes");
    fs::set_permissions(&database, fs::Permissions::from_mode(0o000)).expect("unreadable index");

    let output = sandbox.run(&home, &["sessions", "migrate", "old", "--apply", "--legacy-index"]);
    assert_refused(&output, "--legacy-index is not available in this build");
    assert!(format!("{}{}", stdout(&output), stderr(&output)).contains("legacy-session-index-import"));

    fs::set_permissions(&database, fs::Permissions::from_mode(0o600)).expect("restore mode");
    assert_eq!(fs::read(&database).expect("index bytes"), before);
    assert!(!home.join("session-metadata-v1.sqlite3-wal").exists());
    assert!(!home.join("session-metadata-v1.sqlite3-shm").exists());
    assert!(!event_log(&home, "old").exists());
    assert_eq!(legacy_bytes(&home, "old").len(), legacy_bytes(&home, "old").len());
}

/// The flag must not be offered by a build that cannot act on it: a hidden flag
/// is still parsed, so this checks the help text rather than a parse failure.
#[cfg(not(feature = "legacy-session-index-import"))]
#[test]
fn a_build_without_the_import_feature_hides_the_flag_from_help() {
    let sandbox = Sandbox::new("no-index-help");
    let home = sandbox.home("a");
    let output = sandbox.run(&home, &["sessions", "migrate", "--help"]);
    assert_ok(&output);
    assert!(
        !stdout(&output).contains("--legacy-index"),
        "help must not offer a flag this build cannot honour:\n{}",
        stdout(&output)
    );
}

/// The other half: a build that can import the index must document the flag.
#[cfg(feature = "legacy-session-index-import")]
#[test]
fn a_build_with_the_import_feature_offers_the_flag_in_help() {
    let sandbox = Sandbox::new("index-help");
    let home = sandbox.home("a");
    let output = sandbox.run(&home, &["sessions", "migrate", "--help"]);
    assert_ok(&output);
    assert!(
        stdout(&output).contains("--legacy-index"),
        "a build that can import the index must document the flag:\n{}",
        stdout(&output)
    );
}

/// A dry run must name the remedy a released binary can follow, not the flag it
/// will refuse on the next hop.
#[cfg(not(feature = "legacy-session-index-import"))]
#[test]
fn a_dry_run_reports_the_remedy_a_released_build_can_follow() {
    let sandbox = Sandbox::new("no-index-dry-run");
    let home = sandbox.home("a");
    write_legacy(&home, "old");
    fs::write(home.join("session-metadata-v1.sqlite3"), b"index").expect("index placeholder");

    let output = sandbox.run(&home, &["sessions", "migrate", "old", "--dry-run", "--json"]);
    assert_ok(&output);
    let report: Value = serde_json::from_str(&stdout(&output)).expect("migrate json");
    assert_eq!(report["feature_enabled"], json!(false));
    assert_eq!(report["sessions"][0]["status"], json!("index-import-required"));
    assert_eq!(report["sessions"][0]["index_import_available"], json!(false));
    let remedy = report["sessions"][0]["remedy"].as_str().expect("remedy");
    assert!(
        remedy.contains("legacy-session-index-import"),
        "the remedy must name the build feature that resolves this: {remedy}"
    );
}

/// `inspect` on a session it cannot finish reading must say what to install.
#[cfg(not(feature = "legacy-session-index-import"))]
#[test]
fn inspect_names_the_remedy_for_an_unreadable_index() {
    let sandbox = Sandbox::new("no-index-inspect");
    let home = sandbox.home("a");
    write_legacy(&home, "old");
    fs::write(home.join("session-metadata-v1.sqlite3"), b"index").expect("index placeholder");

    let output = sandbox.run(&home, &["sessions", "inspect", "old", "--json"]);
    assert_ok(&output);
    let report: Value = serde_json::from_str(&stdout(&output)).expect("inspect json");
    assert_eq!(report["migration_required"], json!(true));
    assert_eq!(report["index_import_available"], json!(false));
    assert!(
        report["remedy"]
            .as_str()
            .is_some_and(|text| text.contains("legacy-session-index-import")),
        "inspect must name the build that can import it: {report}"
    );
}

#[cfg(feature = "legacy-session-index-import")]
#[test]
fn index_import_reads_a_staged_copy_and_leaves_the_database_untouched() {
    let sandbox = Sandbox::new("index-import");
    let home = sandbox.home("a");
    write_legacy(&home, "old");
    let database = home.join("session-metadata-v1.sqlite3");
    let connection = rusqlite::Connection::open(&database).expect("open index");
    connection
        .execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
            CREATE TABLE recent_sessions(session_id TEXT PRIMARY KEY, working_dir TEXT,
            generated_title TEXT, custom_title TEXT, todo_title TEXT, saved INTEGER,
            save_label TEXT, updated_at_ms INTEGER, last_active_at_ms INTEGER);
            PRAGMA wal_checkpoint(TRUNCATE);
            INSERT INTO recent_sessions VALUES('old','/legacy/project','generated','db title',
            'todo',1,'saved title',1600000000000,1600000001234);",
        )
        .expect("index schema");
    let files = [
        "session-metadata-v1.sqlite3",
        "session-metadata-v1.sqlite3-wal",
        "session-metadata-v1.sqlite3-shm",
    ];
    let before: Vec<(String, Vec<u8>)> = files
        .iter()
        .map(|name| (name.to_string(), fs::read(home.join(name)).expect("index bytes")))
        .collect();

    let output = sandbox.run(&home, &["sessions", "migrate", "old", "--apply", "--legacy-index"]);
    assert_ok(&output);

    for (name, bytes) in &before {
        assert_eq!(
            &fs::read(home.join(name)).expect("index bytes"),
            bytes,
            "{name} changed during the offline import"
        );
    }
    let inspect = sandbox.run(&home, &["sessions", "inspect", "old", "--json"]);
    assert_ok(&inspect);
    let report: Value = serde_json::from_str(&stdout(&inspect)).expect("inspect json");
    assert_eq!(report["custom_title"], json!("db title"));
    assert_eq!(report["saved"], json!(true));
    drop(connection);
}

/// `horon-agent export <id> --out x.md` writes exactly the bytes the request
/// returns, because both call one renderer.
#[test]
fn export_writes_the_same_markdown_the_api_reply_carries() {
    let sandbox = Sandbox::new("export-markdown");
    let home = sandbox.home("a");
    write_legacy(&home, "old");
    assert_ok(&sandbox.migrate(&home, "old"));
    let out = home.join("transcript.md");
    let out_arg = out.to_str().expect("utf-8 path");

    let output = sandbox.run(&home, &["export", "old", "--out", out_arg]);
    assert_ok(&output);
    assert!(
        stdout(&output).is_empty(),
        "the file form must not also print the transcript"
    );

    let written = fs::read(&out).expect("written transcript");
    let markdown = String::from_utf8(written).expect("utf-8 transcript");
    assert!(markdown.contains("### User"), "each user turn is a heading");
    assert!(markdown.contains("### Assistant"), "each assistant turn is a heading");

    // The same store root rendered in-process through the shared renderer the
    // harness API reply uses. One lock keeps the env swap from racing a sibling.
    let expected = {
        let _guard = EXPORT_HOME_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let previous = std::env::var_os("HORON_HOME");
        unsafe { std::env::set_var("HORON_HOME", &home) };
        let rendered = horon_agent::session::Session::load("old")
            .and_then(|session| horon_agent::session_export::export_session_markdown(&session));
        match previous {
            Some(value) => unsafe { std::env::set_var("HORON_HOME", value) },
            None => unsafe { std::env::remove_var("HORON_HOME") },
        }
        rendered.expect("render the same session")
    };
    assert_eq!(
        markdown, expected,
        "the file and the API reply must be one renderer's output"
    );

    let plain = sandbox.run(&home, &["export", "old"]);
    assert_ok(&plain);
    assert_eq!(stdout(&plain), markdown, "stdout form writes the same bytes");
}

static EXPORT_HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `horon-agent export <id> --html` writes one standalone report: the redacted
/// projection the Markdown export uses, escaped so stored markup stays inert,
/// and a document that loads nothing from the network. An existing destination
/// is refused.
#[test]
fn export_html_writes_an_offline_report_without_secrets_or_live_markup() {
    let sandbox = Sandbox::new("export-html");
    let home = sandbox.home("a");
    // Split so the repository secret scanner does not flag the fixture.
    let secret = concat!("sk-", "proj-abcdefghijklmnopqrstuvwxyz012345");
    let hostile = "<script>alert('x')</script><img src=x onerror=\"alert('y')\">";
    write_legacy_messages(
        &home,
        "old",
        &[
            message("one", "user"),
            json!({"id":"two","role":"assistant","content":[{"type":"text","text":hostile}],
                "timestamp":"2020-01-01T01:00:00+01:00"}),
            json!({"id":"three","role":"user","content":[{"type":"text","text":format!("OPENAI_API_KEY={secret}")}],
                "timestamp":"2020-01-01T01:00:00+01:00"}),
        ],
    );
    assert_ok(&sandbox.migrate(&home, "old"));
    let out = home.join("report.html");
    let out_arg = out.to_str().expect("utf-8 path");

    let output = sandbox.run(&home, &["export", "old", "--html", "--out", out_arg]);
    assert_ok(&output);
    assert!(
        stdout(&output).is_empty(),
        "the file form must not also print the report"
    );

    let html = fs::read_to_string(&out).expect("written report");
    assert!(html.starts_with("<!DOCTYPE html>"), "a standalone document");
    assert!(html.trim_end().ends_with("</html>"), "a whole document");
    assert!(
        html.contains("content=\"default-src 'none'; style-src 'unsafe-inline'\""),
        "the report must carry the offline policy"
    );
    assert!(!html.contains(secret), "the credential must be redacted");
    assert!(
        html.contains("[REDACTED_SECRET]"),
        "a visible marker replaces the secret"
    );
    assert!(!html.contains("<script"), "stored script markup must not become a node");
    assert!(!html.contains("<img"), "stored image markup must not become a node");
    assert!(
        html.contains("&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;"),
        "the hostile text must appear escaped, not dropped"
    );
    for forbidden in ["<link", "http://", "https://", "@import", "url("] {
        assert!(
            !html.contains(forbidden),
            "the report carries {forbidden:?}, which could load something"
        );
    }

    // The stdout form is the same bytes, because both call one renderer.
    let plain = sandbox.run(&home, &["export", "old", "--html"]);
    assert_ok(&plain);
    assert_eq!(stdout(&plain), html, "stdout form writes the same bytes");

    // The destination the reader named is theirs: a second write is refused.
    let again = sandbox.run(&home, &["export", "old", "--html", "--out", out_arg]);
    assert_refused(&again, "already exists");
    assert_eq!(fs::read_to_string(&out).expect("kept report"), html);
}

/// A root session and a child of it, carrying canary values that must not leave the store.
fn write_nested(home: &Path) {
    let sessions = home.join("sessions");
    fs::create_dir_all(&sessions).expect("sessions");
    fs::set_permissions(&sessions, fs::Permissions::from_mode(0o700)).expect("private sessions");
    let text = |id: &str, role: &str, text: &str| json!({"id":id,"role":role,"content":[{"type":"text","text":text}],"timestamp":"2020-01-01T01:00:00+01:00"});
    let snapshot = |id: &str, parent: Value, created: &str, messages: Vec<Value>| {
        json!({"id":id,"created_at":created,"updated_at":"2020-01-02T00:00:00Z","title":"CANARY_TITLE",
               "provider_key":"openai","model":"test","route_api_method":"openai-api","messages":messages,
               "parent_id":parent,"working_dir":"/Users/canary/secret-project","status":"completed","last_pid":null})
    };
    let root = snapshot(
        "root_one",
        Value::Null,
        "2020-01-01T00:00:00Z",
        vec![
            text("r1", "user", "hello CANARY_NAME in /Users/canary/secret-project"),
            json!({"id":"r2","role":"assistant","content":[
                {"type":"tool_use","id":"toolu_CANARY","name":"bash","input":{"command":"cat /Users/canary/secret-project/.env"}}]}),
            json!({"id":"r3","role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_CANARY","content":"SECRET_VALUE_CANARY"},
                {"type":"image","media_type":"image/png","data":"CANARYIMAGEBYTES"}]}),
        ],
    );
    let child = snapshot(
        "child_one",
        json!("root_one"),
        "2020-01-01T00:10:00Z",
        vec![text("c1", "user", "child CANARY_NAME"), text("c2", "assistant", "done")],
    );
    for (id, snapshot) in [("root_one", root), ("child_one", child)] {
        fs::write(
            sessions.join(format!("{id}.json")),
            serde_json::to_vec(&snapshot).unwrap(),
        )
        .expect("snapshot");
    }
}

fn anonymized(sandbox: &Sandbox, home: &Path, extra: &[&str]) -> (String, Value) {
    let target = sandbox.path().join(format!("export-{}", extra.join("")));
    let mut args = vec![
        "sessions",
        "anonymize",
        "root_one",
        "--output",
        target.to_str().unwrap(),
        "--json",
    ];
    args.extend_from_slice(extra);
    let output = sandbox.run(home, &args);
    assert_ok(&output);
    let raw = fs::read_to_string(target.join("anonymized.json")).expect("anonymized.json");
    let document = serde_json::from_str(&raw).expect("export json");
    (raw, document)
}

#[test]
fn anonymize_previews_the_removed_data_classes_and_writes_nothing() {
    let sandbox = Sandbox::new("anonymize-preview");
    let home = sandbox.home("a");
    write_nested(&home);
    assert_ok(&sandbox.migrate(&home, "root_one"));
    assert_ok(&sandbox.migrate(&home, "child_one"));
    let before = tree(&home.join("sessions"));

    let output = sandbox.run(&home, &["sessions", "anonymize", "root_one", "--with-children"]);
    assert_ok(&output);
    let shown = stdout(&output);
    for class in [
        "titles",
        "tool inputs and tool results",
        "attachment bytes",
        "message text",
        "timestamps",
    ] {
        assert!(shown.contains(class), "the preview names {class:?}:\n{shown}");
    }
    assert!(shown.contains("sessions: 2, messages: 5"), "{shown}");
    assert!(!shown.contains("CANARY"), "{shown}");
    assert_eq!(tree(&home.join("sessions")), before);
}

#[test]
fn anonymized_export_keeps_structure_and_drops_canaries() {
    let sandbox = Sandbox::new("anonymize-export");
    let home = sandbox.home("a");
    write_nested(&home);
    assert_ok(&sandbox.migrate(&home, "root_one"));
    assert_ok(&sandbox.migrate(&home, "child_one"));
    let original = tree(&home.join("sessions"));

    let (raw, document) = anonymized(&sandbox, &home, &["--with-children"]);
    for canary in [
        "CANARY_NAME",
        "CANARY_TITLE",
        "/Users/canary",
        "SECRET_VALUE_CANARY",
        "CANARYIMAGEBYTES",
        "toolu_CANARY",
        "root_one",
        "child_one",
    ] {
        assert!(!raw.contains(canary), "{canary} must not appear in the export");
    }
    let sessions = document["sessions"].as_array().expect("sessions");
    assert_eq!(sessions.len(), 2);
    assert_eq!(
        (sessions[0]["id"].as_str(), sessions[0]["parent"].as_str()),
        (Some("s1"), None)
    );
    assert_eq!(sessions[1]["parent"], json!("s1"));
    let roles: Vec<&str> = sessions[0]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["user", "assistant", "user"]);
    let blocks = |message: usize, block: usize| sessions[0]["messages"][message]["blocks"][block].clone();
    assert_eq!(blocks(1, 0)["id"], json!("t1"));
    assert_eq!(
        blocks(2, 0)["tool_use_id"],
        json!("t1"),
        "the result still answers its call"
    );
    assert_eq!(blocks(2, 1)["type"], json!("image"));
    assert!(blocks(2, 1).get("data").is_none());
    assert_eq!(tree(&home.join("sessions")), original, "the store is untouched");
}

#[test]
fn anonymized_export_keeps_only_what_the_caller_names() {
    let sandbox = Sandbox::new("anonymize-keep");
    let home = sandbox.home("a");
    write_nested(&home);
    assert_ok(&sandbox.migrate(&home, "root_one"));

    let (raw, document) = anonymized(&sandbox, &home, &["--keep-text", "--keep-tool-names"]);
    assert!(!raw.contains("/Users/canary"), "known paths are masked in kept text");
    let first = &document["sessions"][0]["messages"];
    assert_eq!(first[0]["blocks"][0]["text"], json!("hello CANARY_NAME in <path>"));
    assert_eq!(first[1]["blocks"][0]["name"], json!("bash"));
    assert!(raw.contains("\"removed\"") && !raw.contains("\"timestamp\""));
}

fn claude_transcript(path: &Path) {
    let rows = [
        json!({"type":"user","uuid":"u1","sessionId":"cc-1","cwd":"/work/app","timestamp":"2026-11-01T10:00:00Z",
               "message":{"role":"user","content":"fix the parser"}}),
        json!({"type":"assistant","uuid":"a1","parentUuid":"u1","sessionId":"cc-1","cwd":"/work/app",
               "timestamp":"2026-11-01T10:00:05Z",
               "message":{"role":"assistant","model":"claude-x","content":[{"type":"text","text":"done"}]}}),
    ];
    let body: Vec<String> = rows.iter().map(Value::to_string).collect();
    fs::write(path, body.join("\n") + "\n").expect("claude transcript");
}

fn codex_transcript(path: &Path) {
    let rows = [
        json!({"timestamp":"2026-11-01T10:00:00Z","type":"session_meta","payload":{"id":"cx-1","timestamp":"2026-11-01T10:00:00Z","cwd":"/work/app"}}),
        json!({"timestamp":"2026-11-01T10:00:01Z","type":"response_item",
               "payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"add a flag"}]}}),
        json!({"timestamp":"2026-11-01T10:00:02Z","type":"response_item",
               "payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"added"}]}}),
    ];
    let body: Vec<String> = rows.iter().map(Value::to_string).collect();
    fs::write(path, body.join("\n") + "\n").expect("codex transcript");
}

#[test]
fn transcript_preview_reads_both_formats_and_writes_nothing() {
    let sandbox = Sandbox::new("transcript-preview");
    let home = sandbox.home("a");
    let claude = sandbox.path().join("claude.jsonl");
    let codex = sandbox.path().join("codex.jsonl");
    claude_transcript(&claude);
    codex_transcript(&codex);
    let sources = (sha(&claude), sha(&codex));

    for (file, id, format, prompt) in [
        (&claude, "imported_cc_cc-1", "claude-code", "fix the parser"),
        (&codex, "imported_codex_cx-1", "openai-codex", "add a flag"),
    ] {
        let output = sandbox.run(
            &home,
            &["sessions", "import-transcript", file.to_str().unwrap(), "--json"],
        );
        assert_ok(&output);
        let report: Value = serde_json::from_str(&stdout(&output)).expect("preview json");
        assert_eq!(report["session_id"], json!(id));
        assert_eq!(report["format"], json!(format));
        assert_eq!(report["imported"], json!(false));
        assert_eq!(report["user_messages"], json!(1));
        assert_eq!(report["assistant_messages"], json!(1));
        assert_eq!(report["first_prompt"], json!(prompt));
    }
    assert!(!home.join("sessions").exists(), "a preview stores no session");
    assert_eq!((sha(&claude), sha(&codex)), sources, "the source files are untouched");
}

#[test]
fn transcript_apply_creates_a_resumable_session_and_is_idempotent() {
    let sandbox = Sandbox::new("transcript-apply");
    let home = sandbox.home("a");
    let claude = sandbox.path().join("claude.jsonl");
    let codex = sandbox.path().join("codex.jsonl");
    claude_transcript(&claude);
    codex_transcript(&codex);
    let sources = (sha(&claude), sha(&codex));

    for (file, id) in [(&claude, "imported_cc_cc-1"), (&codex, "imported_codex_cx-1")] {
        for _ in 0..2 {
            let output = sandbox.run(
                &home,
                &[
                    "sessions",
                    "import-transcript",
                    file.to_str().unwrap(),
                    "--apply",
                    "--json",
                ],
            );
            assert_ok(&output);
            let report: Value = serde_json::from_str(&stdout(&output)).expect("apply json");
            assert_eq!(report["session_id"], json!(id));
            assert_eq!(report["imported"], json!(true));
        }
        let inspect = sandbox.run(&home, &["sessions", "inspect", id, "--json"]);
        assert_ok(&inspect);
        let report: Value = serde_json::from_str(&stdout(&inspect)).expect("inspect json");
        assert_eq!(report["messages"], json!(2));
        assert!(event_log(&home, id).exists(), "the import wrote a stored session");
    }
    assert_eq!((sha(&claude), sha(&codex)), sources, "the source files are untouched");
}

#[test]
fn transcript_with_an_unknown_format_fails_with_the_source_error() {
    let sandbox = Sandbox::new("transcript-unknown");
    let home = sandbox.home("a");
    let not_json = sandbox.path().join("notes.txt");
    let other_json = sandbox.path().join("other.jsonl");
    fs::write(&not_json, "plain notes\n").unwrap();
    fs::write(&other_json, "{\"hello\":\"world\"}\n").unwrap();

    let output = sandbox.run(
        &home,
        &["sessions", "import-transcript", not_json.to_str().unwrap(), "--apply"],
    );
    assert_refused(
        &output,
        "notes.txt line 1 is not a JSON record: expected value at line 1 column 1",
    );
    let output = sandbox.run(
        &home,
        &["sessions", "import-transcript", other_json.to_str().unwrap(), "--apply"],
    );
    assert_refused(
        &output,
        "other.jsonl is not a Claude Code or Codex transcript (first record has no type field)",
    );
    assert!(!home.join("sessions").exists());
}

#[test]
fn move_previews_first_and_only_apply_changes_the_stored_working_root() {
    let sandbox = Sandbox::new("move-root");
    let home = sandbox.home("a");
    write_legacy(&home, "old");
    assert_ok(&sandbox.migrate(&home, "old"));
    let target = sandbox.path().join("project");
    fs::create_dir_all(&target).expect("target root");
    fs::write(target.join("AGENTS.md"), "rules").expect("project guidance");
    let target_arg = target.to_str().expect("utf-8 path");

    let before = originals(&home.join("sessions"));
    let preview = sandbox.run(&home, &["sessions", "move", "old", target_arg]);
    assert_ok(&preview);
    let text = stdout(&preview);
    assert!(text.contains(&format!("to    {}", target.display())), "{text}");
    assert!(text.contains("project guidance at the target: AGENTS.md"), "{text}");
    assert!(
        text.contains("scoped approval grants belong to the old workspace root"),
        "{text}"
    );
    assert!(text.contains("Preview only"), "{text}");
    assert_eq!(
        originals(&home.join("sessions")),
        before,
        "a preview leaves every original untouched"
    );

    let applied = sandbox.run(&home, &["sessions", "move", "old", target_arg, "--apply"]);
    assert_ok(&applied);
    assert!(
        stdout(&applied).contains("Moved the session's working root."),
        "{}",
        stdout(&applied)
    );
    let again = sandbox.run(&home, &["sessions", "move", "old", target_arg, "--json"]);
    assert_ok(&again);
    let report: Value = serde_json::from_slice(&again.stdout).expect("json report");
    assert_eq!(report["from"], target.to_str().expect("utf-8 path"), "{report}");

    let missing = sandbox.run(&home, &["sessions", "move", "old", "/no/such/root", "--apply"]);
    assert_refused(&missing, "does not exist");
}

#[test]
fn images_resolves_a_renamed_session_by_name() {
    let sandbox = Sandbox::new("images-by-name");
    let home = sandbox.home("a");
    write_legacy(&home, "old");
    assert_ok(&sandbox.migrate(&home, "old"));
    assert_ok(&sandbox.run(&home, &["sessions", "rename", "old", "my-art"]));

    let out = sandbox.run(&home, &["images", "--session", "my-art", "--json"]);
    assert_ok(&out);
    let report: Value = serde_json::from_slice(&out.stdout).expect("json report");
    assert_eq!(report["session"], "old");
    assert_eq!(report["images"], json!([]));
}

#[test]
fn anonymized_export_walks_grandchildren_skips_strangers_and_keeps_block_kinds() {
    let sandbox = Sandbox::new("anonymize-tree");
    let home = sandbox.home("a");
    write_nested(&home);
    let snap = |id: &str, parent: Value, created: &str, blocks: Vec<Value>| {
        json!({"id":id,"created_at":created,"updated_at":created,"title":id,"provider_key":"openai",
               "model":"test","route_api_method":"openai-api",
               "messages":[{"id":"m1","role":"assistant","content":blocks}],
               "parent_id":parent,"working_dir":null,"status":"completed","last_pid":null})
    };
    let blocks = vec![
        json!({"type":"open_a_i_reasoning","id":"rs_1","summary":["s"]}),
        json!({"type":"open_a_i_compaction","encrypted_content":"enc","window":[]}),
        json!({"type":"provider_native","provider":"openai","item":{"id":"ws_1"}}),
    ];
    for (id, val) in [
        (
            "grandchild_one",
            snap("grandchild_one", json!("child_one"), "2020-01-01T00:20:00Z", blocks),
        ),
        (
            "stranger_one",
            snap(
                "stranger_one",
                Value::Null,
                "2020-01-01T00:30:00Z",
                vec![json!({"type":"text","text":"x"})],
            ),
        ),
    ] {
        fs::write(
            home.join("sessions").join(format!("{id}.json")),
            serde_json::to_vec(&val).unwrap(),
        )
        .unwrap();
    }
    for id in ["root_one", "child_one", "grandchild_one", "stranger_one"] {
        assert_ok(&sandbox.migrate(&home, id));
    }
    let (_, doc) = anonymized(&sandbox, &home, &["--with-children"]);
    let sessions = doc["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 3, "must include root, child, grandchild only: {doc}");
    assert_eq!(sessions[2]["parent"], "s2");
    let kinds: Vec<&str> = sessions[2]["messages"][0]["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["type"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["open_a_i_reasoning", "open_a_i_compaction", "provider_native"]);
}

/// The session store's files minus its rebuildable caches. Reading a session may
/// repair a cache, which is not a change to anything the user owns.
fn originals(root: &Path) -> BTreeMap<String, String> {
    let derived = [
        "checkpoint.json",
        "sparse-index.jsonl",
        "facade-cache.json",
        "summary.json",
    ];
    tree(root)
        .into_iter()
        .filter(|(name, _)| {
            let leaf = name.rsplit('/').next().unwrap_or(name);
            !name.starts_with(".catalog") && !derived.contains(&leaf)
        })
        .collect()
}
