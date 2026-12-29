//! Real-process QA for the non-destructive session commands.
//!
//! Every case spawns the shipped `horon-agent` binary against an isolated HOME,
//! so a command that only works in memory fails here. Each adversarial case
//! captures the refusal text and proves the originals are byte-identical.
#![cfg(unix)]

use horon_agent::session::event_store_api as store;
use serde_json::{Value, json};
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

fn session_id(raw: &str) -> store::SessionId {
    store::SessionId::parse(raw).expect("session id")
}

fn paths(home: &Path) -> store::SessionPaths {
    store::SessionPaths::new(home.join("sessions"))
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

/// Two machines continue one session apart. Both histories stay, and the person
/// chooses which one goes on.
#[test]
fn a_session_continued_on_two_machines_goes_on_after_a_choice() {
    let sandbox = Sandbox::new("branches");
    let (here, there) = (sandbox.home("here"), sandbox.home("there"));
    let bundles = [sandbox.path().join("first"), sandbox.path().join("second")];
    let bundles = bundles.map(|path| path.to_str().expect("utf-8 path").to_owned());
    write_legacy(&here, "old");
    assert_ok(&sandbox.migrate(&here, "old"));
    assert_ok(&sandbox.run(&here, &["sessions", "export", "old", "--output", &bundles[0]]));
    let imported = sandbox.run(&there, &["sessions", "import", &bundles[0]]);
    assert_ok(&imported);
    let again = sandbox.run(&there, &["sessions", "import", &bundles[0]]);
    assert!(stdout(&again).contains("(0 new)"), "{}", stdout(&again));

    assert_ok(&sandbox.run(&here, &["sessions", "rename", "old", "kept here"]));
    assert_ok(&sandbox.run(&there, &["sessions", "rename", "old", "from there"]));
    assert_ok(&sandbox.run(&there, &["sessions", "export", "old", "--output", &bundles[1]]));
    let parted = sandbox.run(&here, &["sessions", "import", &bundles[1]]);
    assert_refused(&parted, "horon session select old <head>");
    assert_refused(&sandbox.run(&here, &["export", "old"]), "continued on two machines");

    let inspect = || -> Value {
        let output = sandbox.run(&here, &["sessions", "inspect", "old", "--json"]);
        assert_ok(&output);
        serde_json::from_slice(&output.stdout).expect("inspect json")
    };
    let report = inspect();
    assert_eq!(report["selected_head"], Value::Null);
    assert_eq!(report["branches"].as_array().map(Vec::len), Some(2));
    assert_refused(&sandbox.run(&here, &["sessions", "select", "old", "zz"]), "none of the");

    let head = report["branches"][1]["head"].as_str().expect("head");
    assert_ok(&sandbox.run(&here, &["sessions", "select", "old", &head[..8]]));
    assert_eq!(inspect()["selected_head"], json!(head));
    assert_ok(&sandbox.run(&here, &["export", "old"]));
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

#[test]
fn migrate_dry_run_into_fresh_home_succeeds_without_creating_sessions_dir() {
    let sandbox = Sandbox::new("migrate-fresh-dry-run");
    let legacy = sandbox.home("legacy");
    let fresh = sandbox.home("fresh");
    write_legacy(&legacy, "old");

    let output = sandbox.run(
        &fresh,
        &[
            "sessions",
            "migrate",
            "--all",
            "--from",
            legacy.to_str().expect("utf-8 path"),
            "--json",
        ],
    );
    assert_ok(&output);
    let report: Value = serde_json::from_str(&stdout(&output)).expect("migrate dry-run json");
    assert_eq!(report["mode"], "dry-run");
    assert_eq!(report["failures"], json!([]));
    assert_eq!(report["sessions"][0]["session_id"], "old");
    assert_eq!(report["sessions"][0]["status"], "ready");
    assert!(
        !fresh.join("sessions").exists(),
        "dry-run must not create the destination sessions directory"
    );
}

/// A damaged session tells how to save it, and saving it says how to go on.
/// A log with nothing readable leaves no empty folder behind.
#[test]
fn a_damaged_session_says_how_to_save_the_readable_part() {
    let sandbox = Sandbox::new("salvage");
    let home = sandbox.home("a");
    write_legacy(&home, "old");
    assert_ok(&sandbox.migrate(&home, "old"));
    let log = event_log(&home, "old");
    let mut bytes = fs::read(&log).expect("log");
    bytes.extend_from_slice(b"not a record\n");
    fs::write(&log, &bytes).expect("damage");
    let output = sandbox.home("out");
    let recover = |name: &str| {
        let output = output.join(name);
        let result = sandbox.run(
            &home,
            &[
                "session",
                "recover-to",
                "old",
                "--output",
                output.to_str().expect("utf-8 path"),
            ],
        );
        (output, result)
    };

    assert_refused(&sandbox.run(&home, &["--resume", "old"]), "recover-to old");
    let (saved, result) = recover("saved");
    assert_ok(&result);
    let said = String::from_utf8_lossy(&result.stdout).into_owned();
    assert!(said.contains("to go on with the recovered copy"), "{said}");
    fs::remove_dir_all(home.join("sessions").join("old")).expect("set aside");
    fs::rename(saved.join("old"), home.join("sessions").join("old")).expect("put back");
    assert_ok(&sandbox.run(&home, &["session", "doctor"]));

    fs::write(&log, b"not a record\n").expect("damage");
    let (nothing, result) = recover("nothing");
    assert_refused(&result, "nothing of session old was recovered");
    assert!(!nothing.exists());
}

#[test]
fn the_piped_session_list_shows_the_name_a_session_was_given() {
    let sandbox = Sandbox::new("renamed");
    let home = sandbox.home("home");
    write_legacy(&home, "named");
    assert_ok(&sandbox.run(&home, &["session", "migrate", "named", "--apply"]));
    assert_ok(&sandbox.run(&home, &["session", "rename", "named", "Quarterly report"]));
    let listed = sandbox.run(&home, &["--resume"]);
    assert_ok(&listed);
    assert!(stdout(&listed).contains("named\tQuarterly report\t"), "{listed:?}");
}

/// The store's own refusal speaks of a writer, which says nothing about what
/// to close.
#[test]
fn changing_an_open_session_says_that_it_is_open() {
    let sandbox = Sandbox::new("open");
    let home = sandbox.home("home");
    write_legacy(&home, "open");
    assert_ok(&sandbox.run(&home, &["session", "migrate", "open", "--apply"]));
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join("sessions").join("open").join(".writer.lock"))
        .expect("lock file");
    lock.lock().expect("hold the session");
    let folder = home.to_str().expect("utf-8 path");
    for change in [
        &["session", "rename", "open", "new name", "--json"][..],
        &["session", "move", "open", folder, "--apply"],
        &["session", "archive", "open", "--json"],
        &["session", "restore", "open", "--json"],
        &["session", "delete", "open", "--yes", "--json"],
    ] {
        let output = sandbox.run(&home, change);
        assert_refused(&output, "the session is open in horon-tui");
        assert!(!stderr(&output).contains("writer"), "{output:?}");
    }
}
