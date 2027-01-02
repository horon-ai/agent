use super::*;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use tempfile::TempDir;

fn temp_root() -> TempDir {
    TempDir::new().expect("temp dir")
}

fn session(name: &str) -> String {
    format!("ses_monitor_{name}")
}

struct RecordingSink {
    queued: Mutex<Vec<(String, String)>>,
    busy: Mutex<bool>,
}

impl RecordingSink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            queued: Mutex::new(Vec::new()),
            busy: Mutex::new(false),
        })
    }

    fn summaries(&self) -> Vec<String> {
        self.queued
            .lock()
            .unwrap()
            .iter()
            .map(|(_, summary)| summary.clone())
            .collect()
    }

    fn wake_ids(&self) -> Vec<String> {
        self.queued.lock().unwrap().iter().map(|(id, _)| id.clone()).collect()
    }
}

impl WakeSink for RecordingSink {
    fn enqueue(&self, wake_id: &str, summary: &str) -> Result<String, WakeError> {
        if *self.busy.lock().unwrap() {
            return Err(WakeError::Busy);
        }
        let mut queued = self.queued.lock().unwrap();
        if let Some(existing) = queued.iter().find(|(id, _)| id == wake_id) {
            return Ok(existing.0.clone());
        }
        queued.push((wake_id.to_string(), summary.to_string()));
        Ok(wake_id.to_string())
    }

    fn is_queued(&self, wake_id: &str) -> Result<bool, WakeError> {
        Ok(self.queued.lock().unwrap().iter().any(|(id, _)| id == wake_id))
    }
}

fn runtime_with(root: &Path, name: &str, clock: Arc<ManualClock>, sink: Arc<RecordingSink>) -> MonitorRuntime {
    MonitorRuntime::open_in(root, &session(name), clock, sink, Arc::new(PermissiveCommandPolicy))
        .expect("open monitor runtime")
}

fn write_file(path: &Path, content: &str) {
    std::fs::write(path, content).expect("write watched file");
}

fn first_change(runtime: &mut MonitorRuntime, id: &str) -> MonitorRecord {
    runtime.tick().expect("tick");
    runtime.inspect(id).expect("monitor exists")
}

#[test]
fn persistent_monitor_restores_a_file_watch_and_reports_the_offline_change() {
    let root = temp_root();
    let dir = temp_root();
    let path = dir.path().join("offline.log");
    write_file(&path, "before\n");
    let name = "restore_file";

    {
        let clock = Arc::new(ManualClock::new());
        let sink = RecordingSink::new();
        let mut runtime = runtime_with(root.path(), name, clock, sink);
        let created = runtime
            .create(MonitorSpec::file(path.to_string_lossy()), None)
            .expect("create");
        let baselined = first_change(&mut runtime, &created.id);
        assert_eq!(baselined.changes, 0, "the baseline is not a change");
    }

    write_file(&path, "before\nafter the process went down\n");

    let clock = Arc::new(ManualClock::new());
    let sink = RecordingSink::new();
    let mut runtime = runtime_with(root.path(), name, Arc::clone(&clock), Arc::clone(&sink));
    let monitors = runtime.list();
    assert_eq!(monitors.len(), 1, "the file monitor is restored");
    assert_eq!(monitors[0].status, MonitorStatus::Running);

    runtime.tick().expect("tick after restore");
    let summaries = sink.summaries();
    assert_eq!(summaries.len(), 1, "one coalesced wake: {summaries:?}");
    assert!(summaries[0].contains("offline.log"), "got {}", summaries[0]);
    assert!(summaries[0].contains("changed"), "got {}", summaries[0]);
}

#[test]
fn persistent_monitor_command_reports_needs_rearm_and_one_line_after_rearm() {
    let root = temp_root();
    let dir = temp_root();
    let counter = dir.path().join("counter.txt");
    let command = format!("printf 'started\\n' >> {}", counter.display());
    let name = "rearm_command";

    let id = {
        let clock = Arc::new(ManualClock::new());
        let sink = RecordingSink::new();
        let mut runtime = runtime_with(root.path(), name, clock, sink);
        let created = runtime
            .create(MonitorSpec::command(command.clone()), None)
            .expect("create command monitor");
        created.id
    };

    let clock = Arc::new(ManualClock::new());
    let sink = RecordingSink::new();
    let mut runtime = runtime_with(root.path(), name, Arc::clone(&clock), Arc::clone(&sink));
    let restored = runtime.inspect(&id).expect("restored monitor");
    assert_eq!(
        restored.status,
        MonitorStatus::NeedsRearm,
        "a restore never restarts a command"
    );
    assert!(
        !counter.exists(),
        "no process ran during the restore, so the counter file does not exist yet"
    );

    runtime.start_command(&id).expect("rearm starts the command");
    for _ in 0..200 {
        if std::fs::read_to_string(&counter).is_ok_and(|body| body.lines().count() == 1) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let body = std::fs::read_to_string(&counter).expect("counter exists");
    assert_eq!(
        body.lines().count(),
        1,
        "exactly ONE line after the restart and rearm: {body:?}"
    );
    runtime.cancel(&id, "test finished").expect("cancel");
}

#[test]
fn persistent_monitor_command_permission_denial_starts_nothing() {
    struct DenyAll;

    impl CommandPolicy for DenyAll {
        fn check(&self, _command: &str, _cwd: Option<&Path>, _session_id: &str) -> Result<(), String> {
            Err("this session may not run commands".to_string())
        }

        fn working_dir(&self, requested: Option<&Path>, _session_id: &str) -> Option<std::path::PathBuf> {
            requested.map(Path::to_path_buf)
        }

        fn confine(
            &self,
            command: std::process::Command,
            _session_id: &str,
        ) -> crate::monitor::MonitorResult<std::process::Command> {
            Ok(command)
        }
    }

    let root = temp_root();
    let dir = temp_root();
    let marker = dir.path().join("should-not-exist");
    let clock = Arc::new(ManualClock::new());
    let sink = RecordingSink::new();
    let mut runtime =
        MonitorRuntime::open_in(root.path(), &session("denied"), clock, sink, Arc::new(DenyAll)).expect("open");

    let created = runtime
        .create(MonitorSpec::command(format!("touch {}", marker.display())), None)
        .expect("create");
    let error = runtime.start_command(&created.id).expect_err("the policy refuses");
    assert_eq!(error.kind(), MonitorErrorKind::Invalid);
    assert!(!marker.exists(), "a refused command never runs");
}

#[test]
fn persistent_monitor_unacked_wake_is_redelivered_after_a_restart() {
    let root = temp_root();
    let dir = temp_root();
    let path = dir.path().join("pending.log");
    write_file(&path, "one\n");
    let clock = Arc::new(ManualClock::new());
    let sink = RecordingSink::new();
    let mut runtime = runtime_with(root.path(), "pending_restart", clock, sink);
    runtime
        .create(MonitorSpec::file(path.to_string_lossy()), None)
        .expect("create");
    runtime.tick().expect("baseline");

    let wake_id = crate::durable_runtime::new_id();
    let payload = crate::durable_runtime::Payload::WakePending(crate::durable_runtime::WakePending {
        monitor_id: "unused".to_string(),
        monitor_seq: 4,
        summary: "pending from before the crash".to_string(),
    });
    runtime.store_mut().append(&wake_id, payload).expect("pending");
    drop(runtime);

    let sink_again = RecordingSink::new();
    let mut reopened = runtime_with(
        root.path(),
        "pending_restart",
        Arc::new(ManualClock::new()),
        Arc::clone(&sink_again),
    );
    assert_eq!(
        sink_again.wake_ids(),
        vec![wake_id.clone()],
        "the recorded id is reused"
    );
    assert_eq!(
        sink_again.summaries(),
        vec!["pending from before the crash".to_string()]
    );

    let second = reopened.redeliver_pending().expect("redeliver again");
    assert!(second.is_empty(), "the ack makes the second pass a no-op");
    assert_eq!(sink_again.summaries().len(), 1, "the wake is delivered exactly once");
}

#[test]
fn persistent_monitor_command_stops_at_its_exit_and_still_reports_it() {
    let root = temp_root();
    let clock = Arc::new(ManualClock::new());
    let sink = RecordingSink::new();
    let mut runtime = runtime_with(root.path(), "exit", Arc::clone(&clock), Arc::clone(&sink));
    let id = runtime
        .create(MonitorSpec::command("echo working; sleep 1; echo last; exit 3"), None)
        .expect("create")
        .id;
    runtime.start_command(&id).expect("start");
    for _ in 0..2000 {
        runtime.tick().expect("tick");
        if runtime.inspect(&id).expect("monitor").status == MonitorStatus::Stopped {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    let record = runtime.inspect(&id).expect("monitor");
    assert_eq!(
        record.status,
        MonitorStatus::Stopped,
        "a command that ended is not running"
    );
    assert_eq!(
        sink.summaries().len(),
        1,
        "the pacer holds the exit back: {:?}",
        sink.summaries()
    );
    assert!(runtime.owes_wake(&id), "the exit is still to be delivered");

    clock.advance(Duration::from_secs(30));
    runtime.tick().expect("tick without a new change");
    let summaries = sink.summaries();
    assert!(
        summaries[1].contains("exited with status 3, last output: [stdout] last"),
        "got {summaries:?}"
    );
    assert!(!runtime.owes_wake(&id));

    drop(runtime);
    let reopened = runtime_with(root.path(), "exit", clock, sink);
    assert!(
        reopened.list().is_empty(),
        "an ended command does not ask to be rearmed"
    );
}

#[test]
fn command_watcher_rearm_after_grace_timeout_clears_stale_readers_and_queue() {
    let dir = temp_root();
    let marker = dir.path().join("ran").to_string_lossy().replace('\\', "/");
    let spool_dir = dir.path().join("spool");
    let command = format!(
        "if [ ! -f '{marker}' ]; then touch '{marker}'; echo first; (sleep 1; echo orphan-from-run-1) & exit 0; else echo second; fi"
    );
    let mut watcher = CommandWatcher::prepare(
        &MonitorSpec::command(command),
        Box::new(FileSpool::new(spool_dir).expect("spool")),
    )
    .expect("prepare watcher");

    watcher
        .start("ses_monitor_rearm_grace", &PermissiveCommandPolicy)
        .expect("start run 1");
    let mut run1_exited = false;
    for _ in 0..300 {
        let changes = watcher.poll();
        if changes.iter().any(|change| change.kind == ChangeKind::Exited) {
            run1_exited = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        run1_exited,
        "run 1 must finish via reader grace even while a grandchild holds stdout"
    );

    // Rearm immediately while run 1's orphan subshell is still alive and holding run 1's pipe.
    watcher
        .start("ses_monitor_rearm_grace", &PermissiveCommandPolicy)
        .expect("start run 2");
    let mut run2_changes = Vec::new();
    let mut run2_exited = false;
    for _ in 0..300 {
        let changes = watcher.poll();
        if changes.iter().any(|change| change.kind == ChangeKind::Exited) {
            run2_exited = true;
        }
        run2_changes.extend(changes);
        if run2_exited {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(run2_exited, "run 2 must exit cleanly after rearm");

    // Wait past the orphan subshell's delayed write and confirm it never leaks into run 2's queue.
    std::thread::sleep(Duration::from_millis(700));
    run2_changes.extend(watcher.poll());
    let run2_text: String = run2_changes
        .iter()
        .map(|change| format!("{} {}", change.summary, change.detail))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        run2_text.contains("second"),
        "run 2 must report its own output: {run2_text}"
    );
    assert!(
        !run2_text.contains("orphan-from-run-1"),
        "run 1's orphaned reader must not inject output into run 2: {run2_text}"
    );
}

#[test]
fn monitor_cancel_stops_grandchild() {
    if !horon_agent_platform::process::process_groups_supported() {
        return;
    }
    let dir = temp_root();
    let pid_file = dir.path().join("gc.pid");
    let spool_dir = dir.path().join("spool");
    let cmd = format!("sleep 30 & echo $! > '{}'; wait", pid_file.display());
    let mut watcher = CommandWatcher::prepare(
        &MonitorSpec::command(cmd),
        Box::new(FileSpool::new(spool_dir).expect("spool")),
    )
    .expect("prepare watcher");
    let shell_pid = watcher
        .start("ses_monitor_cancel_grandchild", &PermissiveCommandPolicy)
        .expect("start watcher");

    let mut gc_pid = None;
    for _ in 0..100 {
        if let Ok(text) = std::fs::read_to_string(&pid_file)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            gc_pid = Some(pid);
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let gc_pid = gc_pid.expect("grandchild pid should be recorded");

    watcher.cancel();
    std::thread::sleep(Duration::from_millis(100));

    let still_running = horon_agent_platform::is_process_running(gc_pid);
    if still_running {
        horon_agent_platform::terminate_process(gc_pid, Duration::from_millis(50));
    }
    assert!(
        !still_running,
        "monitor grandchild pid {gc_pid} survived watcher.cancel()"
    );
    assert_eq!(
        horon_agent_platform::try_reap_child_process(shell_pid).expect("reap check"),
        None,
        "monitor shell pid {shell_pid} remained an unreaped zombie"
    );
}
