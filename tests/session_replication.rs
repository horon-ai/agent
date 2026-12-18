//! Real-surface replication QA: two separate HOMEs, each with a real
//! `horon-agent serve` daemon and a real `api-bridge`, driven through the Rust
//! SDK and (when enabled) the TypeScript SDK.
//!
//! Everything here crosses a process and a Unix socket. The stores are the
//! production layout under each HOME, so an import that only "works" in memory
//! fails here.
//!
//! Set `HORON_AGENT_TS_QA=1` with `packages/sdk/typescript/dist` built to run the
//! TypeScript leg against the same sockets.

#![cfg(unix)]

use horon_agent::session::event_store_api as store;
use horon_agent_sdk::{ConnectOptions, ErrorKind, HoronAgentClient, SessionEventPage};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const BINARY: &str = env!("CARGO_BIN_EXE_horon-agent");

struct Instance {
    root: PathBuf,
    home: PathBuf,
    api_socket: PathBuf,
    daemon: Child,
    bridge: Child,
}

impl Instance {
    fn start(root: &Path, label: &str) -> Self {
        let base = root.join(label);
        let home = base.join("home");
        let runtime = base.join("rt");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::create_dir_all(&runtime).expect("runtime");
        let api_socket = base.join("api.sock");
        let daemon = spawn(&home, &runtime, &["serve", "--no-update"]);
        wait_for_socket(&runtime.join("horon-agent.sock"), Duration::from_secs(30));
        let bridge = spawn(
            &home,
            &runtime,
            &[
                "api-bridge",
                "--no-update",
                "--api-socket",
                api_socket.to_str().expect("utf-8 socket path"),
            ],
        );
        wait_for_socket(&api_socket, Duration::from_secs(30));
        Self {
            root: base,
            home,
            api_socket,
            daemon,
            bridge,
        }
    }

    fn client(&self) -> HoronAgentClient {
        HoronAgentClient::connect(ConnectOptions {
            socket_path: Some(self.api_socket.clone()),
            client_name: "replication-qa/1.0".into(),
            request_timeout: Some(Duration::from_secs(30)),
            ensure_runtime: false,
            supports_user_response: false,
            supports_ask_requests: false,
            supports_permission_requests: false,
            a2ui: None,
        })
        .unwrap_or_else(|error| panic!("connect to the bridge: {error}\n{}", self.logs()))
    }

    fn logs(&self) -> String {
        let read = |name: &str| std::fs::read_to_string(self.root.join("rt").join(name)).unwrap_or_default();
        format!(
            "daemon.log:\n{}\nbridge.log:\n{}",
            read("daemon.log"),
            read("bridge.log")
        )
    }

    fn paths(&self) -> store::SessionPaths {
        store::SessionPaths::new(self.home.join("sessions"))
    }

    fn stop(&mut self) {
        let _ = self.bridge.kill();
        let _ = self.daemon.kill();
        let _ = self.bridge.wait();
        let _ = self.daemon.wait();
    }

    /// Stop both processes and start fresh ones in the same HOME, keeping the
    /// stored sessions. Replacing the whole value instead would drop the old
    /// instance, which deletes the directory the new one just bound.
    fn restart(&mut self) {
        self.stop();
        let base = self.root.clone();
        let home = base.join("home");
        let runtime = base.join("rt");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::create_dir_all(&runtime).expect("runtime");
        let api_socket = base.join("api.sock");
        let daemon = spawn(&home, &runtime, &["serve", "--no-update"]);
        wait_for_socket(&runtime.join("horon-agent.sock"), Duration::from_secs(30));
        let bridge = spawn(
            &home,
            &runtime,
            &[
                "api-bridge",
                "--no-update",
                "--api-socket",
                api_socket.to_str().expect("utf-8 socket path"),
            ],
        );
        wait_for_socket(&api_socket, Duration::from_secs(30));
        self.api_socket = api_socket;
        self.daemon = daemon;
        self.bridge = bridge;
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.stop();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn spawn(home: &Path, runtime: &Path, args: &[&str]) -> Child {
    let log_name = if args.first() == Some(&"serve") {
        "daemon.log"
    } else {
        "bridge.log"
    };
    let log = std::fs::File::create(runtime.join(log_name)).expect("log file");
    let errors = log.try_clone().expect("log clone");
    Command::new(BINARY)
        .args(args)
        .env("HORON_HOME", home)
        .env("HORON_AGENT_RUNTIME_DIR", runtime)
        .env("HORON_AGENT_NO_AUTO_UPDATE", "1")
        .env("HORON_AGENT_MEMORY_ENABLED", "0")
        .env("HORON_AGENT_MEMORY_SIDECAR_ENABLED", "0")
        .env("HORON_AGENT_NON_INTERACTIVE", "1")
        .env_remove("HORON_AGENT_SOCKET")
        .env_remove("HORON_AGENT_API_SOCKET")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(errors))
        .spawn()
        .expect("spawn horon-agent")
}

/// Serializes the process-spawning tests: each starts four child processes,
/// and running three of them at once starves the daemons' startup window.
fn instance_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn wait_for_socket(path: &Path, deadline: Duration) {
    let start = Instant::now();
    loop {
        if UnixStream::connect(path).is_ok() {
            return;
        }
        if start.elapsed() >= deadline {
            let log = path
                .parent()
                .and_then(|dir| std::fs::read_to_string(dir.join("daemon.log")).ok())
                .unwrap_or_default();
            panic!(
                "socket {} never became connectable within {deadline:?}; daemon log:\n{log}",
                path.display()
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn scratch_root(label: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let short: String = label.chars().filter(|ch| ch.is_ascii_alphanumeric()).take(4).collect();
    // The OS spelling, not `/private/tmp`: that path exists only on macOS and
    // made every replication test fail on Linux with `PermissionDenied` (#226).
    // The canonical form matters on macOS, where `/var` is a symlink and the
    // store rejects a path that walks through one.
    let base = std::env::temp_dir()
        .canonicalize()
        .expect("the OS temporary directory must resolve");
    let root = base.join(format!("hs{}-{short}{n}", std::process::id()));
    std::fs::create_dir_all(&root).expect("scratch root");
    root
}

fn canonical_pairs(page: &SessionEventPage) -> Vec<(String, String)> {
    page.events
        .iter()
        .map(|event| (event.event_id.clone(), event.canonical_json.clone()))
        .collect()
}

struct ScratchRoot(PathBuf);

impl Drop for ScratchRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn two_home_replication_history_blob_restart_and_failures() {
    let _serial = instance_lock();
    let root = scratch_root("two-home");
    let _root_guard = ScratchRoot(root.clone());
    let mut a = Instance::start(&root, "a");
    let mut b = Instance::start(&root, "b");
    let result = (|| -> Result<(), String> {
        let client_a = a.client();
        let client_b = b.client();
        assert!(client_a.supports("session_replication_v1"));
        assert!(client_a.supports("session_event_store_v1"));
        assert!(client_a.supports("session_history_cursor_v1"));

        let session = client_a
            .create_session(Some(root.display().to_string()))
            .map_err(|error| format!("create_session: {error}"))?;
        let id = session.session_id.clone();
        client_a
            .send_context_message(&id, "replication fixture message")
            .map_err(|error| format!("send_context_message: {error}"))?;

        let page = client_a
            .export_session_events(&id, Vec::new(), Vec::new(), None)
            .map_err(|error| format!("export: {error}"))?;
        assert!(page.events.len() >= 2, "root plus one message: {page:?}");
        assert!(page.next_cursor.is_none());

        let imported = client_b
            .import_session_events(&page, None)
            .map_err(|error| format!("import: {error}"))?;
        assert_eq!(imported.accepted_ids.len(), page.events.len());
        assert_eq!(imported.heads, page.heads);

        let heads_b = client_b
            .list_session_heads(&id)
            .map_err(|error| format!("heads: {error}"))?;
        assert_eq!(heads_b.heads, page.heads);
        let history = client_b
            .get_history_page(&id, None, None, Some(10))
            .map_err(|error| format!("history: {error}"))?;
        assert_eq!(history.head, page.heads[0]);
        assert!(
            history
                .messages
                .iter()
                .any(|message| message.content.contains("replication fixture message")),
            "imported history must contain the message: {history:?}"
        );

        let reexport = client_b
            .export_session_events(&id, Vec::new(), Vec::new(), None)
            .map_err(|error| format!("re-export: {error}"))?;
        assert_eq!(
            canonical_pairs(&reexport),
            canonical_pairs(&page),
            "imported canonical bytes must be identical, not re-serialized"
        );

        let again = client_b
            .import_session_events(&page, None)
            .map_err(|error| format!("retransmit: {error}"))?;
        assert_eq!(again.accepted_ids, imported.accepted_ids);
        let after = client_b
            .export_session_events(&id, Vec::new(), Vec::new(), None)
            .map_err(|error| format!("export after retransmit: {error}"))?;
        assert_eq!(after.events.len(), reexport.events.len());

        let invalid = client_b
            .get_history_page(&id, None, Some("00000000-0000-4000-8000-000000000000"), Some(5))
            .expect_err("unknown cursor must be refused");
        assert_eq!(
            invalid.kind,
            ErrorKind::Harness(horon_agent_sdk::api::ErrorCode::InvalidRequest)
        );
        let details = invalid.details.expect("typed detail");
        assert_eq!(details.store_code, "invalid_cursor");

        // The cursor walks the whole head on the real socket, one page at a
        // time. Each page is oldest-first inside itself and `next_cursor` moves
        // backwards, so pages are collected and then put in transcript order.
        let mut pages: Vec<Vec<String>> = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let page = client_b
                .get_history_page(&id, None, cursor.as_deref(), Some(1))
                .map_err(|error| format!("cursor page: {error}"))?;
            pages.push(page.messages.iter().map(|message| message.content.clone()).collect());
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
            assert!(pages.len() <= 16, "cursor page walk did not terminate");
        }
        let walked: Vec<String> = pages.into_iter().rev().flatten().collect();
        let whole = client_b
            .get_history_page(&id, None, None, Some(50))
            .map_err(|error| format!("whole history: {error}"))?;
        assert_eq!(
            walked,
            whole
                .messages
                .iter()
                .map(|message| message.content.clone())
                .collect::<Vec<_>>(),
            "paging must equal one full read"
        );
        assert!(walked.iter().any(|text| text.contains("replication fixture message")));

        // A conflicting record over the real socket keeps its typed cause.
        let mut forged = page.events[1].clone();
        let mut value: Value =
            serde_json::from_str(&forged.canonical_json).map_err(|error| format!("parse canonical: {error}"))?;
        value["payload"]["message"]["content"][0]["text"] = json!("forged over the socket");
        forged.canonical_json = store::canonical_json(&value).map_err(|error| format!("recanonicalize: {error}"))?;
        forged.content_hash = store::sha256_hex(b"different-hash");
        let mut forged_page = page.clone();
        forged_page.events = vec![page.events[0].clone(), forged];
        let conflict = client_b
            .import_session_events(&forged_page, None)
            .expect_err("a conflicting record must be refused");
        let conflict_details = conflict.details.expect("typed detail");
        assert_eq!(conflict_details.store_code, "hash_conflict");
        assert!(!conflict_details.retryable);

        let oversized = SessionEventPage {
            session_id: id.clone(),
            heads: Vec::new(),
            events: vec![horon_agent_sdk::api::CanonicalEventRecord {
                event_id: "11111111-1111-4111-8111-111111111111".into(),
                content_hash: "a".repeat(64),
                canonical_json: "x".repeat(17 * 1024 * 1024),
            }],
            next_cursor: None,
            blob_refs: Vec::new(),
            record_refs: Vec::new(),
        };
        let error = client_b
            .import_session_events(&oversized, None)
            .expect_err("oversize envelope must be refused");
        assert_eq!(error.details.expect("typed detail").store_code, "record_too_large");

        let writer =
            store::BlockingWriter::open(b.paths(), store::SessionId::parse(&id).expect("id")).expect("hold B's writer");
        let busy = client_b
            .select_session_head(&id, &page.heads[0])
            .expect_err("a held writer must answer busy");
        let busy_details = busy.details.expect("typed detail");
        assert_eq!(busy_details.store_code, "busy");
        assert!(busy_details.retryable);
        drop(writer);

        let old = raw_old_client(&a.api_socket);
        assert_eq!(old["version"], 1);
        assert!(old["capabilities"].as_array().is_some());

        // A 17 MiB replication frame is above the 16 MiB API envelope but below
        // the bridge's 64 MiB transport cap, so the refusal must come from the
        // API layer and the connection must stay usable.
        let oversized_frame = oversized_frame_refusal(&a.api_socket);
        assert_eq!(oversized_frame["ev"], "error");
        assert_eq!(oversized_frame["code"], "invalid_request");
        assert_eq!(oversized_frame["details"]["store_code"], "record_too_large");

        client_a
            .send_context_message(&id, "after restart marker")
            .map_err(|error| format!("second message: {error}"))?;
        let before_restart = client_a
            .export_session_events(&id, Vec::new(), Vec::new(), None)
            .map_err(|error| format!("export before restart: {error}"))?;
        client_b
            .import_session_events(&before_restart, None)
            .map_err(|error| format!("import before restart: {error}"))?;
        drop(client_a);
        drop(client_b);
        b.restart();
        let client_b = b.client();
        let heads_after = client_b
            .list_session_heads(&id)
            .map_err(|error| format!("heads after restart: {error}"))?;
        assert_eq!(heads_after.heads, before_restart.heads);
        let history_after = client_b
            .get_history_page(&id, None, None, Some(10))
            .map_err(|error| format!("history after restart: {error}"))?;
        assert!(
            history_after
                .messages
                .iter()
                .any(|message| message.content.contains("after restart marker"))
        );
        Ok(())
    })();

    if let Err(error) = &result {
        eprintln!("two-home replication QA failed: {error}");
    }
    a.stop();
    b.stop();
    let _ = std::fs::remove_dir_all(&root);
    result.expect("two-home replication QA");
}

fn oversized_frame_refusal(api_socket: &Path) -> Value {
    let mut stream = UnixStream::connect(api_socket).expect("connect");
    let hello =
        b"{\"v\":1,\"id\":1,\"req\":\"hello\",\"min_version\":1,\"max_version\":1,\"client\":\"oversize-probe/0.1\"}\n";
    stream.write_all(hello).expect("write hello");
    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut line = String::new();
    reader.read_line(&mut line).expect("hello reply");

    // 17 MiB of escaped payload: above the 16 MiB API envelope, below the
    // bridge's 64 MiB transport frame cap.
    let payload = "x".repeat(17 * 1024 * 1024);
    let frame = format!(
        "{{\"v\":1,\"id\":2,\"req\":\"import_session_events\",\"session_id\":\"oversize_probe\",\"events\":[{{\"event_id\":\"11111111-1111-4111-8111-111111111111\",\"content_hash\":\"{}\",\"canonical_json\":\"{}\"}}]}}\n",
        "a".repeat(64),
        payload
    );
    stream.write_all(frame.as_bytes()).expect("write oversized frame");
    loop {
        line.clear();
        reader.read_line(&mut line).expect("oversize reply");
        let reply: Value = serde_json::from_str(&line).expect("reply json");
        if reply["reply_to"] == 2 {
            return reply;
        }
    }
}

fn raw_old_client(api_socket: &Path) -> Value {
    let mut stream = UnixStream::connect(api_socket).expect("connect");
    let hello =
        b"{\"v\":1,\"id\":1,\"req\":\"hello\",\"min_version\":1,\"max_version\":1,\"client\":\"old-client/0.1\"}\n";
    stream.write_all(hello).expect("write hello");
    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut line = String::new();
    reader.read_line(&mut line).expect("hello reply");
    let hello: Value = serde_json::from_str(&line).expect("hello json");
    stream
        .write_all(b"{\"v\":1,\"id\":2,\"req\":\"list_sessions\"}\n")
        .expect("write list");
    loop {
        line.clear();
        reader.read_line(&mut line).expect("list reply");
        let frame: Value = serde_json::from_str(&line).expect("list json");
        if frame["reply_to"] == 2 {
            assert_eq!(frame["ev"], "sessions");
            break;
        }
    }
    hello
}
