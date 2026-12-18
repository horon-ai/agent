use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

use super::*;

const CHILD_TEST: &str = "durable_runtime::tests::child_writer_process";
const CHILD_DEADLINE: Duration = Duration::from_secs(120);

fn temp_root() -> TempDir {
    TempDir::new().expect("temp dir")
}

fn open(root: &Path, session: &str) -> DurableRuntimeStore {
    DurableRuntimeStore::open_in(root, session).expect("open journal")
}

fn open_with(root: &Path, session: &str, limits: JournalLimits, hooks: Option<JournalHook>) -> DurableRuntimeStore {
    DurableRuntimeStore::open_in_with(root, session, JournalOptions { limits, hooks })
        .expect("open journal with options")
}

fn journal_path(root: &Path, session: &str) -> PathBuf {
    root.join(session).join(JOURNAL_FILE_NAME)
}

fn accepted(content: &str) -> Payload {
    Payload::InputAccepted(InputAccepted {
        client_id: Some("client-1".to_string()),
        content: content.to_string(),
        images: Vec::new(),
        urgent: false,
        source: "user".to_string(),
    })
}

fn started() -> Payload {
    Payload::InputStarted(InputStarted { run_id: None })
}

fn committed() -> Payload {
    Payload::InputCommitted(InputCommitted { run_id: None })
}

fn run_started() -> Payload {
    Payload::RunStarted(RunStarted::new(None))
}

fn cut_final_row(path: &Path, cut_from_end: usize) -> Vec<u8> {
    let bytes = std::fs::read(path).expect("read journal");
    let cut = bytes
        .len()
        .checked_sub(cut_from_end)
        .expect("journal is longer than the cut");
    let truncated = bytes[..cut].to_vec();
    let tail_start = truncated
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map(|position| position + 1)
        .unwrap_or(0);
    let torn = truncated[tail_start..].to_vec();
    std::fs::write(path, &truncated).expect("write the truncated journal");
    torn
}

fn rewrite_rows(path: &Path, edit: impl FnOnce(&mut Vec<Value>)) {
    let text = std::fs::read_to_string(path).expect("read journal text");
    let mut rows: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("row is json"))
        .collect();
    edit(&mut rows);
    let mut out = String::new();
    for row in rows {
        out.push_str(&serde_json::to_string(&row).expect("row serializes"));
        out.push('\n');
    }
    std::fs::write(path, out).expect("write rewritten journal");
}

#[test]
fn append_and_replay_round_trip() {
    let temp = temp_root();
    let session = "ses_round_trip";
    let mut store = open(temp.path(), session);

    let input = new_id();
    let run = new_id();
    let operation = new_id();
    let monitor = new_id();
    let wake = new_id();

    let first = store.append(&input, accepted("hello")).expect("accept");
    assert_eq!(first.seq, 2, "a new journal starts with its checkpoint at seq 1");
    assert_eq!(first.kind, RecordKind::InputAccepted);
    assert_eq!(
        store
            .append(
                &input,
                Payload::InputStarted(InputStarted {
                    run_id: Some(run.clone())
                })
            )
            .expect("start")
            .seq,
        3
    );
    store
        .append(&run, Payload::RunStarted(RunStarted::new(Some(input.clone()))))
        .expect("run started");
    store
        .append(
            &run,
            Payload::RunStopped(RunStopped::new(StopCause::Completed, Some(input.clone()))),
        )
        .expect("run stopped");
    store
        .append(
            &input,
            Payload::InputCommitted(InputCommitted {
                run_id: Some(run.clone()),
            }),
        )
        .expect("commit");
    store
        .append(
            &operation,
            Payload::ControlApplying(ControlApplying {
                action: "abort_run".to_string(),
                digest: "sha256:abc".to_string(),
            }),
        )
        .expect("control applying");
    store
        .append(
            &operation,
            Payload::ControlTerminal(ControlTerminal {
                result: json!({"status": "applied"}),
            }),
        )
        .expect("control terminal");
    store
        .append(
            &monitor,
            Payload::MonitorUpsert(MonitorUpsert {
                monitor_kind: "file".to_string(),
                spec: json!({"path": "/tmp/watched"}),
            }),
        )
        .expect("monitor upsert");
    store
        .append(
            &monitor,
            Payload::MonitorCheckpoint(MonitorCheckpoint {
                monitor_seq: 3,
                summary: "changed".to_string(),
                detail: Value::Null,
            }),
        )
        .expect("monitor checkpoint");
    store
        .append(
            &wake,
            Payload::WakePending(WakePending {
                monitor_id: monitor.clone(),
                monitor_seq: 3,
                summary: "changed".to_string(),
            }),
        )
        .expect("wake pending");
    store
        .append(
            &wake,
            Payload::WakeAcked(WakeAcked {
                delivered_input_id: Some(input.clone()),
            }),
        )
        .expect("wake acked");

    let last_seq = store.last_seq();
    let state = store.snapshot().expect("snapshot");
    assert!(state.inputs.is_empty());
    assert_eq!(state.undetermined_inputs().count(), 0);
    assert_eq!(state.input_receipts[&input].phase, InputReceiptPhase::Committed);
    assert_eq!(
        state.runs[&run].stop.as_ref().expect("stop row").cause,
        StopCause::Completed
    );
    assert_eq!(state.last_stop().expect("last stop").0, &run);
    assert_eq!(state.controls[&operation].phase, ControlPhase::Terminal);
    assert_eq!(
        state.monitors[&monitor]
            .last_checkpoint
            .as_ref()
            .expect("monitor checkpoint")
            .monitor_seq,
        3
    );
    assert!(state.wakes[&wake].acked);
    assert_eq!(state.pending_wakes().count(), 0);

    drop(store);
    let mut reopened = open(temp.path(), session);
    assert_eq!(reopened.last_seq(), last_seq);
    assert_eq!(reopened.snapshot().expect("replayed state"), state);
    let records = read_journal_records(reopened.journal_path()).expect("read rows");
    assert_eq!(records.len() as u64, last_seq, "one row per sequence number");
    assert_eq!(
        records.iter().map(|record| record.seq).collect::<Vec<_>>(),
        (1..=last_seq).collect::<Vec<_>>()
    );
    assert_eq!(records[0].kind, RecordKind::Checkpoint);
}

#[test]
fn corrupt_complete_row_blocks_open() {
    let temp = temp_root();

    let session = "ses_corrupt_json";
    let mut store = open(temp.path(), session);
    store.append(&new_id(), accepted("x")).expect("accept");
    drop(store);
    let path = journal_path(temp.path(), session);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("open for corrupt append");
    file.write_all(b"{\"v\":1,\"seq\":3\n").expect("write corrupt row");
    drop(file);
    let error = DurableRuntimeStore::open_in(temp.path(), session).expect_err("corrupt row must block");
    assert_eq!(error.kind(), JournalErrorKind::Corrupt);

    let session = "ses_corrupt_shape";
    let mut store = open(temp.path(), session);
    store.append(&new_id(), accepted("x")).expect("accept");
    drop(store);
    let path = journal_path(temp.path(), session);
    rewrite_rows(&path, |rows| {
        let last = rows.last_mut().expect("accept row");
        last["payload"] = json!({"unexpected": true});
    });
    let error = DurableRuntimeStore::open_in(temp.path(), session).expect_err("payload mismatch must block");
    assert_eq!(error.kind(), JournalErrorKind::Corrupt);

    let session = "ses_no_checkpoint";
    let mut store = open(temp.path(), session);
    store.append(&new_id(), accepted("x")).expect("accept");
    drop(store);
    let path = journal_path(temp.path(), session);
    rewrite_rows(&path, |rows| {
        rows.remove(0);
    });
    let error = DurableRuntimeStore::open_in(temp.path(), session)
        .expect_err("a journal without its first checkpoint must block");
    assert_eq!(error.kind(), JournalErrorKind::Corrupt);
}

#[test]
fn partial_tail_is_preserved_and_prefix_replayed() {
    let temp = temp_root();
    let session = "ses_partial";
    let mut store = open(temp.path(), session);
    let input = new_id();
    store.append(&input, accepted("first")).expect("accept one");
    let before = store.snapshot().expect("state before the crash");
    store.append(&new_id(), accepted("second")).expect("accept two");
    let path = journal_path(temp.path(), session);
    let torn = cut_final_row(&path, 17);
    assert!(!torn.contains(&b'\n'), "the preserved tail is an incomplete row");

    let mut repaired = open(temp.path(), session);
    assert_eq!(repaired.recoveries().len(), 1);
    let report = repaired.recoveries()[0].clone();
    assert_eq!(std::fs::read(&report.preserved_tail).expect("tail"), torn);
    assert_eq!(report.source_generation, 1);
    assert_eq!(repaired.generation(), 2);
    let state = repaired.snapshot().expect("replayed prefix");
    assert_eq!(state, before);
    assert_eq!(repaired.last_seq(), report.rewritten_seq);

    let next = new_id();
    let appended = repaired
        .append(&next, accepted("after recovery"))
        .expect("append after recovery");
    assert_eq!(appended.seq, report.rewritten_seq + 1);
    drop(repaired);
    let mut reopened = open(temp.path(), session);
    assert_eq!(reopened.last_seq(), appended.seq);
    assert_eq!(reopened.snapshot().expect("state").inputs.len(), 2);
}

#[test]
fn compaction_preserves_live_state() {
    let temp = temp_root();
    let session = "ses_compact";
    let limits = JournalLimits {
        compact_records: 8,
        ..JournalLimits::default()
    };
    let mut store = open_with(temp.path(), session, limits, None);

    let pending = new_id();
    store.append(&pending, accepted("waiting")).expect("pending");
    let uncertain = new_id();
    store.append(&uncertain, accepted("uncertain")).expect("uncertain");
    store.append(&uncertain, started()).expect("start uncertain");
    let run = new_id();
    store.append(&run, run_started()).expect("run started");
    let monitor = new_id();
    store
        .append(
            &monitor,
            Payload::MonitorUpsert(MonitorUpsert {
                monitor_kind: "file".to_string(),
                spec: json!({"path": "/tmp/watched"}),
            }),
        )
        .expect("monitor");
    let wake = new_id();
    store
        .append(
            &wake,
            Payload::WakePending(WakePending {
                monitor_id: monitor.clone(),
                monitor_seq: 1,
                summary: "changed".to_string(),
            }),
        )
        .expect("wake");
    let delivered = new_id();
    store.append(&delivered, accepted("delivered")).expect("delivered");
    store.append(&delivered, started()).expect("delivered start");
    store.append(&delivered, committed()).expect("delivered commit");

    for index in 0..20 {
        let churn = new_id();
        store
            .append(&churn, accepted(&format!("churn {index}")))
            .expect("churn accept");
        store.append(&churn, started()).expect("churn start");
        store.append(&churn, committed()).expect("churn commit");
    }

    let state = store.snapshot().expect("state after compaction");
    assert!(store.generation() >= 2, "compaction must have rewritten the file");
    let records = read_journal_records(store.journal_path()).expect("rows");
    assert_eq!(records[0].kind, RecordKind::Checkpoint);

    assert!(state.inputs.contains_key(&pending));
    assert_eq!(state.inputs[&uncertain].phase, InputPhase::Started);
    assert_eq!(state.undetermined_inputs().count(), 1);
    assert!(state.runs.contains_key(&run));
    assert_eq!(state.live_runs().count(), 1);
    assert_eq!(state.pending_wakes().count(), 1);
    assert!(state.pending_wakes().any(|(id, _)| id == &wake));
    assert_eq!(state.input_receipts[&delivered].phase, InputReceiptPhase::Committed);

    let last_seq = store.last_seq();
    drop(store);
    let mut reopened = open(temp.path(), session);
    assert_eq!(reopened.last_seq(), last_seq);
    assert_eq!(reopened.snapshot().expect("replayed state"), state);
}

#[test]
fn fsync_failure_rolls_back_the_row_and_keeps_state() {
    let temp = temp_root();
    let session = "ses_fsync";
    let counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let attempts = Arc::clone(&counter);
    let hooks = hook(move |point| {
        if point == JournalIoPoint::RecordFileSync {
            let attempt = attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            if attempt == 2 {
                return Err(std::io::Error::other("injected file sync failure"));
            }
        }
        Ok(())
    });
    let mut store = open_with(temp.path(), session, JournalLimits::default(), Some(hooks));

    let kept = new_id();
    store.append(&kept, accepted("kept")).expect("first append is durable");
    let durable_len = store.journal_bytes();
    let durable_seq = store.last_seq();

    let lost = new_id();
    let error = store
        .append(&lost, accepted("lost"))
        .expect_err("a failed file sync must not be reported as success");
    assert_eq!(error.kind(), JournalErrorKind::Io);
    assert_eq!(store.last_seq(), durable_seq);
    assert_eq!(store.journal_bytes(), durable_len);
    assert_eq!(
        std::fs::metadata(store.journal_path()).expect("journal metadata").len(),
        durable_len,
        "the failed row is truncated away before the lock is released"
    );
    assert!(!store.state().inputs.contains_key(&lost));

    drop(store);
    let mut reopened = open(temp.path(), session);
    let state = reopened.snapshot().expect("state");
    assert!(state.inputs.contains_key(&kept));
    assert!(!state.inputs.contains_key(&lost));
    assert_eq!(reopened.last_seq(), durable_seq);
    let resumed = reopened
        .append(&new_id(), accepted("resumed"))
        .expect("append after rollback");
    assert_eq!(resumed.seq, durable_seq + 1, "no sequence is burned by a failed append");
}

#[test]
fn rename_failure_keeps_the_previous_journal() {
    let temp = temp_root();
    let session = "ses_rename";
    let hooks = hook(|point| {
        if point == JournalIoPoint::RewriteRename {
            return Err(std::io::Error::other("injected rename failure"));
        }
        Ok(())
    });
    let mut store = open_with(temp.path(), session, JournalLimits::default(), Some(hooks));
    let input = new_id();
    store.append(&input, accepted("kept")).expect("append");
    let durable_len = store.journal_bytes();
    let generation = store.generation();
    let before = store.snapshot().expect("state");

    let error = store
        .compact()
        .expect_err("a failed rename must not publish a checkpoint");
    assert_eq!(error.kind(), JournalErrorKind::Io);
    assert_eq!(store.journal_bytes(), durable_len);
    assert_eq!(store.generation(), generation);
    assert_eq!(store.snapshot().expect("state"), before);
    let temp_files: Vec<PathBuf> = std::fs::read_dir(store.directory())
        .expect("list journal dir")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".runtime.tmp-"))
        })
        .collect();
    assert!(temp_files.is_empty(), "a failed replace removes its temp file");

    drop(store);
    let mut reopened = open(temp.path(), session);
    assert_eq!(reopened.snapshot().expect("state"), before);
    reopened
        .append(&new_id(), accepted("after"))
        .expect("append after the failure");
}

struct ChildWriter {
    child: Child,
    lines: Receiver<String>,
    seen: Vec<String>,
}

impl ChildWriter {
    fn spawn(root: &Path, session: &str, writer: u64, writes: u64) -> Self {
        let exe = std::env::current_exe().expect("test binary path");
        let mut child = Command::new(exe)
            .args(["--exact", CHILD_TEST, "--nocapture", "--test-threads=1"])
            .env("DURABLE_RUNTIME_CHILD_ROOT", root)
            .env("DURABLE_RUNTIME_CHILD_SESSION", session)
            .env("DURABLE_RUNTIME_CHILD_WRITER", writer.to_string())
            .env("DURABLE_RUNTIME_CHILD_WRITES", writes.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn the writer child");
        let stdout = child.stdout.take().expect("child stdout");
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                match line {
                    Ok(line) => {
                        if sender.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            child,
            lines,
            seen: Vec::new(),
        }
    }

    fn expect_line(&mut self, needle: &str) {
        let deadline = Instant::now() + CHILD_DEADLINE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                panic!("writer child did not print {needle:?}; output so far: {:?}", self.seen);
            }
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    if line.contains(needle) {
                        return;
                    }
                    self.seen.push(line);
                }
                Err(RecvTimeoutError::Timeout) => {
                    panic!("writer child timed out before {needle:?}; output: {:?}", self.seen)
                }
                Err(RecvTimeoutError::Disconnected) => {
                    panic!("writer child exited before {needle:?}; output: {:?}", self.seen)
                }
            }
        }
    }

    fn release(&mut self) {
        let stdin = self.child.stdin.as_mut().expect("child stdin");
        stdin.write_all(b"go\n").expect("release the child barrier");
        stdin.flush().expect("flush the child barrier");
    }

    fn finish(mut self) -> std::process::ExitStatus {
        self.child.wait().expect("wait for the writer child")
    }
}

#[test]
fn child_writer_process() {
    let Ok(root) = std::env::var("DURABLE_RUNTIME_CHILD_ROOT") else {
        return;
    };
    let session = std::env::var("DURABLE_RUNTIME_CHILD_SESSION").expect("child session");
    let writer: u64 = std::env::var("DURABLE_RUNTIME_CHILD_WRITER")
        .expect("child writer")
        .parse()
        .expect("writer id");
    let writes: u64 = std::env::var("DURABLE_RUNTIME_CHILD_WRITES")
        .expect("child writes")
        .parse()
        .expect("write count");

    println!("ready {writer}");
    eprintln!("child writer {writer} pid {}", std::process::id());
    let mut go = String::new();
    std::io::stdin()
        .read_line(&mut go)
        .expect("wait for the parent barrier");
    assert_eq!(go.trim(), "go");

    let mut store = DurableRuntimeStore::open_in(Path::new(&root), &session).expect("child journal");
    for index in 0..writes {
        let id = new_id();
        store
            .append(&id, run_started())
            .unwrap_or_else(|error| panic!("child {writer} row {index} failed: {error}"));
    }
    println!("done {writer} {writes}");
}

#[test]
fn concurrent_writers_preserve_every_seq() {
    let temp = temp_root();
    let session = "ses_concurrent";
    let writes = 20u64;
    let mut first = ChildWriter::spawn(temp.path(), session, 1, writes);
    let mut second = ChildWriter::spawn(temp.path(), session, 2, writes);

    first.expect_line("ready 1");
    second.expect_line("ready 2");
    first.release();
    second.release();
    first.expect_line("done 1");
    second.expect_line("done 2");
    assert!(first.finish().success(), "first writer child failed");
    assert!(second.finish().success(), "second writer child failed");

    let mut store = open(temp.path(), session);
    let state = store.snapshot().expect("state");
    assert_eq!(state.runs.len() as u64, 2 * writes);
    assert_eq!(store.last_seq(), 2 * writes + 1);
    let records = read_journal_records(store.journal_path()).expect("rows");
    assert_eq!(
        records.iter().map(|record| record.seq).collect::<Vec<_>>(),
        (1..=2 * writes + 1).collect::<Vec<_>>(),
        "two processes never share or skip a sequence number"
    );
    assert_eq!(records[0].kind, RecordKind::Checkpoint);
}
