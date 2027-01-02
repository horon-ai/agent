//! Task lifecycle: task-to-tool-call links, live lookups, and terminal news.
//!
//! These members of [`BackgroundTaskManager`] live in their own module because
//! `background.rs` is at its code-size ratchet. Being a child of the
//! `background` module gives them access to its private state, so moving them
//! changes no visibility for callers.

use super::*;

/// Capacity of the terminal-transition broadcast. A subscriber that falls
/// further behind than this sees `Lagged`; the status file on disk stays the
/// source of truth.
const FINALIZED_CHANNEL_CAPACITY: usize = 256;

/// Upper bound on the once-only task ids remembered in memory, so a
/// long-lived server does not accumulate one entry per task forever.
const FINALIZED_SEEN_LIMIT: usize = 8192;

/// One terminal transition of a background task.
///
/// Sent exactly once per task by whichever path finalized it: natural
/// completion, failure, `cancel_with_grace`, detached or orphan
/// reconciliation, or the abort sweep before an exec reload. `cancelled`
/// separates a user cancellation from a failure because the persisted status
/// has no dedicated cancelled variant. `signal` is `None`: the status file
/// records an exit code but not the signal that produced it.
#[derive(Debug, Clone, PartialEq)]
pub struct FinalizedTask {
    pub task_id: String,
    pub session_id: String,
    pub tool_call_id: Option<String>,
    pub status: BackgroundTaskStatus,
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
    pub cancelled: bool,
}

/// Read the status document written before a task's final update.
///
/// The final write carries progress and event history over from this earlier
/// document. An unreadable or malformed one only means the final document
/// starts from empty defaults, so the failure is logged and not propagated.
async fn read_prior_status(path: &std::path::Path) -> Option<TaskStatusFile> {
    let content = match tokio::fs::read_to_string(path).await {
        Ok(content) => content,
        Err(err) => {
            crate::logging::warn(&format!(
                "background task status {} is unreadable: {err}",
                path.display()
            ));
            return None;
        }
    };
    match serde_json::from_str::<TaskStatusFile>(&content) {
        Ok(status) => Some(status),
        Err(err) => {
            crate::logging::warn(&format!(
                "background task status {} is not valid JSON: {err}",
                path.display()
            ));
            None
        }
    }
}

/// Read a task's output file.
///
/// A detached command writes its bytes straight to the file, so the text may
/// not be valid UTF-8; undecodable bytes become U+FFFD instead of losing it all.
/// It comes back as a terminal would show it, so a progress bar is one line.
pub(super) async fn read_output_text(path: &std::path::Path) -> std::io::Result<String> {
    let bytes = tokio::fs::read(path).await?;
    let text = String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
    Ok(crate::message::printed_text(text))
}

/// The shortened output preview published on completion.
///
/// A task's output artifact is expected to exist, but completion reporting is
/// best effort: an unreadable artifact is logged and reported as empty output
/// rather than losing the completion event.
async fn read_output_preview(path: &std::path::Path, task_id: &str) -> String {
    let output = match read_output_text(path).await {
        Ok(output) => output,
        Err(err) => {
            crate::logging::warn(&format!(
                "background task {task_id} output artifact {} is unreadable: {err}",
                path.display()
            ));
            String::new()
        }
    };
    if output.len() > 500 {
        format!("{}...", crate::util::truncate_str(&output, 500))
    } else {
        output
    }
}

/// Set with this process's first task, so asking for its own tasks reads the
/// shared task directory only when there can be one.
static TASK_RESERVED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Read a finished task's output for detached and orphan reconciliation.
async fn read_task_output(path: &std::path::Path, task_id: &str) -> String {
    match read_output_text(path).await {
        Ok(output) => output,
        Err(err) => {
            crate::logging::warn(&format!(
                "background task {task_id} output artifact {} is unreadable: {err}",
                path.display()
            ));
            String::new()
        }
    }
}

/// Persist an adopted task's buffered output once its work returned.
///
/// The artifact was created when the task was adopted; replacing it with the
/// real output is best effort, so a failure is logged instead of losing the
/// terminal status and completion event that follow.
async fn write_adopted_output(path: &std::path::Path, task_id: &str, output: &str) {
    let mut file = match File::create(path).await {
        Ok(file) => file,
        Err(err) => {
            crate::logging::warn(&format!(
                "background task {task_id} output artifact {} could not be replaced: {err}",
                path.display()
            ));
            return;
        }
    };
    if let Err(err) = file.write_all(output.as_bytes()).await {
        crate::logging::warn(&format!(
            "background task {task_id} output artifact {} could not be written: {err}",
            path.display()
        ));
    }
}

/// The terminal-transition broadcast and the once-only gate that feeds it.
///
/// Cancellation is remembered here rather than decided by the caller: stopping
/// a task's process group makes the task's own future notice the death and
/// publish `Failed` before the cancel path reaches its own write, and the gate
/// keeps whichever arrived first. Knowing that this task was cancelled is what
/// lets that earlier record report the cancellation that caused it, whichever
/// path wins.
pub(super) struct Finalizer {
    tx: tokio::sync::broadcast::Sender<FinalizedTask>,
    sent: std::sync::Mutex<std::collections::HashSet<String>>,
    cancelled: std::sync::Mutex<std::collections::HashSet<String>>,
}

impl Finalizer {
    pub(super) fn new() -> Self {
        Self {
            tx: tokio::sync::broadcast::channel(FINALIZED_CHANNEL_CAPACITY).0,
            sent: std::sync::Mutex::new(std::collections::HashSet::new()),
            cancelled: std::sync::Mutex::new(std::collections::HashSet::new()),
        }
    }

    fn subscribe(&self) -> tokio::sync::broadcast::Receiver<FinalizedTask> {
        self.tx.subscribe()
    }

    /// Broadcast a terminal transition unless this task already produced one.
    ///
    /// Finalization paths can observe the same task twice (a reconciliation
    /// racing a cancel, a status read after a natural finish), so the gate is
    /// keyed by task id rather than by path. Returns whether this call is the
    /// one that published, which is how a cancel path tells "my cancellation is
    /// what the client saw" from "the task had already ended".
    pub(super) fn send_once(&self, status: &TaskStatusFile, cancelled: bool) -> bool {
        {
            let Ok(mut sent) = self.sent.lock() else {
                return false;
            };
            if !sent.insert(status.task_id.clone()) {
                // The gate is closed: this task already published, so this call
                // says nothing and must leave the cancellation mark for the
                // caller to judge. Taking it here would let a dropped record
                // answer as if the client had seen a cancellation.
                return false;
            }
            if sent.len() > FINALIZED_SEEN_LIMIT {
                sent.clear();
                sent.insert(status.task_id.clone());
            }
        }
        // Taken unconditionally, after the gate: a path that already knows it
        // cancelled the task must still clear the mark, or it lingers.
        let marked = self.take_cancelled(&status.task_id);
        let cancelled = cancelled || marked;
        let event = FinalizedTask {
            task_id: status.task_id.clone(),
            session_id: status.session_id.clone(),
            tool_call_id: status.tool_call_id.clone(),
            status: status.status.clone(),
            exit_code: status.exit_code,
            signal: None,
            cancelled,
        };
        // No live subscriber is the normal case for a session with no ACP v2
        // client: the status file on disk already carries the same news.
        if let Err(err) = self.tx.send(event) {
            crate::logging::debug(&format!(
                "background task {} finalization had no receiver: {err}",
                status.task_id
            ));
        }
        true
    }

    /// Remember that this task was cancelled, before anything signals it.
    pub(super) fn mark_cancelled(&self, task_id: &str) {
        let mut cancelled = self.cancelled.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if cancelled.len() > FINALIZED_SEEN_LIMIT {
            // Every mark is removed by the one terminal transition it belongs
            // to, so this only fills when a task never reaches one.
            cancelled.clear();
        }
        cancelled.insert(task_id.to_string());
    }

    /// Take the cancellation mark for this task, if there is one.
    pub(super) fn take_cancelled(&self, task_id: &str) -> bool {
        self.cancelled
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(task_id)
    }
}

impl BackgroundTaskManager {
    /// List all tasks (both running and completed from disk)
    pub async fn list(&self) -> Vec<TaskStatusFile> {
        self.list_matching(|_| true).await
    }

    /// Return only jobs owned by this process for the selected session.
    pub async fn list_local_for_session(&self, session_id: &str) -> Vec<TaskStatusFile> {
        if !TASK_RESERVED.load(std::sync::atomic::Ordering::Acquire) {
            return Vec::new();
        }
        let instance = model::process_instance_token();
        self.list_matching(|task| task.session_id == session_id && task.owner_instance.as_deref() == Some(instance))
            .await
    }

    /// Generate a short, unique task ID
    pub(super) fn generate_task_id() -> String {
        TASK_RESERVED.store(true, std::sync::atomic::Ordering::Release);
        use std::time::{SystemTime, UNIX_EPOCH};
        const TASK_ID_ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis());
        // Use last 6 digits of timestamp + 4 random chars
        let rand_part: String = (0..4)
            .map(|_| {
                let idx = (rand::random::<u8>() as usize) % TASK_ID_ALPHABET.len();
                TASK_ID_ALPHABET[idx] as char
            })
            .collect();
        format!(
            "{}{}",
            &timestamp.to_string()[timestamp.to_string().len().saturating_sub(6)..],
            rand_part
        )
    }

    /// The completion event of an ended task, for a caller that may have missed it.
    pub async fn completion_event(&self, task: TaskStatusFile) -> BackgroundTaskCompleted {
        let output_file = self.output_path_for(&task.task_id);
        BackgroundTaskCompleted {
            output_preview: read_output_preview(&output_file, &task.task_id).await,
            output_file,
            task_id: task.task_id,
            tool_name: task.tool_name,
            display_name: task.display_name,
            session_id: task.session_id,
            status: task.status,
            exit_code: task.exit_code,
            duration_secs: task.duration_secs.unwrap_or(0.0),
            notify: task.notify,
            wake: task.wake,
        }
    }

    async fn list_matching(&self, matches: impl Fn(&TaskStatusFile) -> bool) -> Vec<TaskStatusFile> {
        let mut results = Vec::new();

        // Read all status files from disk
        if let Ok(mut entries) = fs::read_dir(&self.output_dir).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                let path = entry.path();
                if path.extension().map(|e| e == "json").unwrap_or(false)
                    && let Some(status) = self.read_status_file(&path).await
                    && matches(&status)
                {
                    let reconciled = self.finalize_detached_status_if_needed(status, &path).await;
                    let reconciled = self.finalize_orphaned_status_if_needed(reconciled, &path).await;
                    results.push(reconciled);
                }
            }
        }

        // Sort by task_id (which includes timestamp)
        results.sort_by(|a, b| b.task_id.cmp(&a.task_id));
        results
    }

    /// Subscribe to terminal task transitions.
    ///
    /// Every task appears once, whether it finished on its own, failed, was
    /// cancelled, was reconciled after its owner died, or was aborted for a
    /// server reload. Receivers see events published after subscribing only.
    pub fn subscribe_finalized(&self) -> tokio::sync::broadcast::Receiver<FinalizedTask> {
        self.finalizer.subscribe()
    }

    /// How many cancellation marks are waiting for their task's transition.
    ///
    /// A mark is taken by the one terminal event it belongs to, so this is zero
    /// once every cancelled task has been reported. Tests and monitoring read
    /// it to tell a leak from a healthy set.
    pub fn pending_cancelled_marks(&self) -> usize {
        self.finalizer
            .cancelled
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    pub(super) fn emit_finalized(&self, status: &TaskStatusFile, cancelled: bool) -> bool {
        self.finalizer.send_once(status, cancelled)
    }

    /// Tasks running in this process for one session.
    ///
    /// Detached tasks belong to a child process rather than to this process's
    /// task map, so they are not listed here; a task whose terminal status is
    /// already on disk is excluded even if the map removal is still pending.
    ///
    /// The task map is the authority for "live in this process", so the
    /// snapshot waits for the lock instead of probing it: the map entry is
    /// removed only after the terminal status is written, which makes a
    /// `Running` file for a mapped task mean the task future is still running.
    /// A best-effort probe that gives up while another writer holds the lock
    /// would drop exactly those running tasks.
    pub async fn live_tasks_for_session(&self, session_id: &str) -> Vec<TaskStatusFile> {
        let candidates: Vec<PathBuf> = {
            let tasks = self.tasks.read().await;
            tasks
                .values()
                .filter(|task| task.session_id == session_id)
                .map(|task| task.status_path.clone())
                .collect()
        };

        let mut live = Vec::with_capacity(candidates.len());
        for status_path in candidates {
            let Some(status) = self.read_status_file(&status_path).await else {
                continue;
            };
            if status.status != BackgroundTaskStatus::Running {
                continue;
            }
            live.push(status);
        }
        live.sort_by(|a, b| b.task_id.cmp(&a.task_id));
        live
    }

    /// Find the background task a tool call started, live or already terminal.
    ///
    /// Live tasks win over disk state so a running task is reported with its
    /// current progress; when nothing is live the newest matching status file
    /// answers, which lets a caller distinguish "finished" from "unknown".
    pub async fn task_for_tool_call(&self, session_id: &str, call_id: &str) -> Option<TaskStatusFile> {
        if let Some(status) = self
            .live_tasks_for_session(session_id)
            .await
            .into_iter()
            .find(|status| status.tool_call_id.as_deref() == Some(call_id))
        {
            return Some(status);
        }

        let Ok(mut entries) = fs::read_dir(&self.output_dir).await else {
            return None;
        };
        let mut matches = Vec::new();
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let Some(status) = self.read_status_file(&path).await else {
                continue;
            };
            if status.session_id == session_id && status.tool_call_id.as_deref() == Some(call_id) {
                matches.push(status);
            }
        }
        matches.sort_by(|a, b| b.task_id.cmp(&a.task_id));
        matches.into_iter().next()
    }

    /// Spawn a background task and record which tool call asked for it.
    ///
    /// Identical to [`Self::spawn_with_notify`] except that `tool_call_id`,
    /// `command`, and `cwd` are persisted with the task so the daemon can
    /// report and cancel it against the originating tool call.
    #[expect(
        clippy::too_many_arguments,
        reason = "The entry point mirrors the persisted task metadata plus the executor"
    )]
    pub async fn spawn_with_notify_for_tool_call<F, Fut>(
        &self,
        tool_name: &str,
        display_name: Option<String>,
        session_id: &str,
        notify: bool,
        wake: bool,
        tool_call_id: &str,
        command: Option<&str>,
        cwd: Option<&std::path::Path>,
        execute_fn: F,
    ) -> Result<BackgroundTaskInfo>
    where
        F: FnOnce(PathBuf) -> Fut + Send + 'static,
        Fut: Future<Output = Result<TaskResult>> + Send,
    {
        self.spawn_with_notify_impl(
            tool_name,
            display_name,
            session_id,
            notify,
            wake,
            Some(tool_call_id),
            command,
            cwd,
            execute_fn,
        )
        .await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Shared body for the plain and tool-call-linked spawn entry points"
    )]
    pub(super) async fn spawn_with_notify_impl<F, Fut>(
        &self,
        tool_name: &str,
        display_name: Option<String>,
        session_id: &str,
        notify: bool,
        wake: bool,
        tool_call_id: Option<&str>,
        command: Option<&str>,
        cwd: Option<&std::path::Path>,
        execute_fn: F,
    ) -> Result<BackgroundTaskInfo>
    where
        F: FnOnce(PathBuf) -> Fut + Send + 'static,
        Fut: Future<Output = Result<TaskResult>> + Send,
    {
        self.prepare_for_new_task().await?;
        let (notify, wake) = normalize_delivery(notify, wake);
        let task_id = Self::generate_task_id();
        let output_path = self.output_dir.join(format!("{}.output", task_id));
        let status_path = self.output_dir.join(format!("{}.status.json", task_id));
        let started_at_rfc3339 = Timestamp::now().to_rfc3339();
        let tool_call_id_owned = tool_call_id.map(str::to_string);
        let command_owned = command.map(str::to_string);
        let cwd_owned = cwd.map(|path| path.to_string_lossy().into_owned());

        // Write initial status file
        let initial_status = TaskStatusFile {
            task_id: task_id.clone(),
            tool_name: tool_name.to_string(),
            display_name: display_name.clone(),
            session_id: session_id.to_string(),
            status: BackgroundTaskStatus::Running,
            exit_code: None,
            error: None,
            started_at: started_at_rfc3339.clone(),
            completed_at: None,
            duration_secs: None,
            pid: None,
            owner_pid: Some(std::process::id()),
            owner_instance: Some(model::process_instance_token().to_string()),
            detached: false,
            notify,
            wake,
            progress: None,
            event_history: Vec::new(),
            stall_wake_seconds: None,
            tool_call_id: tool_call_id_owned.clone(),
            command: command_owned.clone(),
            cwd: cwd_owned.clone(),
        };
        let json = serde_json::to_string_pretty(&initial_status)?;
        write_status_json_blocking(&status_path, &json).map_err(|error| {
            anyhow::anyhow!(
                "The background task was not started: {} could not be written: {error}",
                status_path.display()
            )
        })?;
        Self::publish_task_started_activity(&task_id, tool_name, display_name.as_deref(), session_id, notify);

        let output_path_clone = output_path.clone();
        let status_path_clone = status_path.clone();
        let task_id_clone = task_id.clone();
        let tool_name_owned = tool_name.to_string();
        let display_name_owned = display_name.clone();
        let session_id_owned = session_id.to_string();
        let started_at = Instant::now();
        let started_at_rfc3339_for_task = started_at_rfc3339.clone();
        let (delivery_flags_tx, delivery_flags_rx) = watch::channel((notify, wake));
        let tasks_for_prune = Arc::clone(&self.tasks);
        let finalizer = Arc::clone(&self.finalizer);
        let (registered_tx, registered_rx) = tokio::sync::oneshot::channel::<()>();

        // Spawn the background task
        let handle = tokio::spawn(async move {
            let result = execute_fn(output_path_clone.clone()).await;

            let duration_secs = started_at.elapsed().as_secs_f64();
            let (status, exit_code, error) = match &result {
                Ok(task_result) => {
                    let status = task_result.status.clone().unwrap_or_else(|| {
                        if task_result.error.is_some() {
                            BackgroundTaskStatus::Failed
                        } else {
                            BackgroundTaskStatus::Completed
                        }
                    });
                    (status, task_result.exit_code, task_result.error.clone())
                }
                Err(e) => (BackgroundTaskStatus::Failed, None, Some(e.to_string())),
            };

            let (notify_flag, wake_flag) = *delivery_flags_rx.borrow();
            let prior_status = read_prior_status(&status_path_clone).await;
            let prior_progress = prior_status.as_ref().and_then(|status| status.progress.clone());
            let prior_event_history = prior_status.map(|status| status.event_history).unwrap_or_else(Vec::new);

            // Update status file
            let mut final_status = TaskStatusFile {
                task_id: task_id_clone.clone(),
                tool_name: tool_name_owned.clone(),
                display_name: display_name_owned.clone(),
                session_id: session_id_owned.clone(),
                status: status.clone(),
                exit_code,
                error: error.clone(),
                started_at: started_at_rfc3339_for_task,
                completed_at: Some(Timestamp::now().to_rfc3339()),
                duration_secs: Some(duration_secs),
                pid: None,
                owner_pid: Some(std::process::id()),
                owner_instance: Some(model::process_instance_token().to_string()),
                detached: false,
                notify: notify_flag,
                wake: wake_flag,
                progress: prior_progress,
                event_history: prior_event_history,
                stall_wake_seconds: None,
                tool_call_id: tool_call_id_owned,
                command: command_owned,
                cwd: cwd_owned,
            };
            push_task_event(
                &mut final_status,
                terminal_event_record(status.clone(), exit_code, error.as_deref()),
            );
            if let Ok(json) = serde_json::to_string_pretty(&final_status) {
                write_status_json(&status_path_clone, &json).await;
            }
            finalizer.send_once(&final_status, false);

            // Drop this task from the live map now that its terminal status is
            // persisted. Order matters: pruning only after the status-file
            // write keeps "in the live map while the status file says Running"
            // equivalent to "a task future is actually executing", which the
            // run_plan duplicate-driver guard and self-dev build reconciliation
            // rely on. Awaiting registration first means a task that finishes
            // instantly cannot race the insert below and leave a permanent
            // phantom entry in the map.
            if let Err(err) = registered_rx.await {
                crate::logging::warn(&format!(
                    "background task {task_id_clone} registered without a registration handle: {err}"
                ));
            }
            tasks_for_prune.write().await.remove(&task_id_clone);

            // Read output preview for notification
            let output_preview = read_output_preview(&output_path_clone, &task_id_clone).await;

            // Publish completion event to the bus
            Bus::global().publish(BusEvent::BackgroundTaskCompleted(BackgroundTaskCompleted {
                task_id: task_id_clone,
                tool_name: tool_name_owned,
                display_name: display_name_owned,
                session_id: session_id_owned,
                status,
                exit_code,
                output_preview,
                output_file: output_path_clone,
                duration_secs,
                notify: notify_flag,
                wake: wake_flag,
            }));

            result
        });

        // Track the running task
        let running_task = RunningTask {
            task_id: task_id.clone(),
            tool_name: tool_name.to_string(),
            display_name,
            session_id: session_id.to_string(),
            status_path: status_path.clone(),
            started_at,
            started_at_rfc3339,
            delivery_flags: delivery_flags_tx,
            handle,
        };

        self.tasks.write().await.insert(task_id.clone(), running_task);
        if registered_tx.send(()).is_err() {
            crate::logging::warn(&format!(
                "background task {task_id} finished before its registration completed"
            ));
        }

        Ok(BackgroundTaskInfo {
            task_id,
            output_file: output_path,
            status_file: status_path,
        })
    }

    /// Adopt a running task and record which tool call asked for it.
    ///
    /// Identical to [`Self::adopt_with_options`] except that `tool_call_id`,
    /// `command`, and `cwd` are persisted with the task.
    #[expect(
        clippy::too_many_arguments,
        reason = "The entry point mirrors the persisted task metadata plus the running handle"
    )]
    pub async fn adopt_with_options_for_tool_call(
        &self,
        tool_name: &str,
        display_name: Option<String>,
        session_id: &str,
        notify: bool,
        wake: bool,
        tool_call_id: &str,
        command: Option<&str>,
        cwd: Option<&std::path::Path>,
        handle: JoinHandle<Result<horon_agent_tool_types::ToolOutput>>,
    ) -> BackgroundTaskInfo {
        self.adopt_with_options_impl(
            tool_name,
            display_name,
            session_id,
            notify,
            wake,
            Some(tool_call_id),
            command,
            cwd,
            handle,
        )
        .await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Shared body for the plain and tool-call-linked adopt entry points"
    )]
    pub(super) async fn adopt_with_options_impl(
        &self,
        tool_name: &str,
        display_name: Option<String>,
        session_id: &str,
        notify: bool,
        wake: bool,
        tool_call_id: Option<&str>,
        command: Option<&str>,
        cwd: Option<&std::path::Path>,
        handle: JoinHandle<Result<horon_agent_tool_types::ToolOutput>>,
    ) -> BackgroundTaskInfo {
        let (notify, wake) = normalize_delivery(notify, wake);
        let task_id = Self::generate_task_id();
        let output_path = self.output_dir.join(format!("{}.output", task_id));
        let status_path = self.output_dir.join(format!("{}.status.json", task_id));
        let tool_call_id_owned = tool_call_id.map(str::to_string);
        let command_owned = command.map(str::to_string);
        let cwd_owned = cwd.map(|path| path.to_string_lossy().into_owned());

        // Retain an output artifact before publishing the running task or
        // returning its ID. Adopted work buffers its output until completion,
        // when the wrapper below replaces this initially empty file. Create it
        // before spawning that wrapper so a fast completion cannot be truncated.
        let created = prepare_task_dir(&self.output_dir)
            .and_then(|()| std::fs::write(&output_path, "").map_err(anyhow::Error::from));
        if let Err(err) = created {
            crate::logging::warn(&format!(
                "background task {task_id} output artifact {} could not be created: {err}",
                output_path.display()
            ));
        }

        let initial_status = TaskStatusFile {
            task_id: task_id.clone(),
            tool_name: tool_name.to_string(),
            display_name: display_name.clone(),
            session_id: session_id.to_string(),
            status: BackgroundTaskStatus::Running,
            exit_code: None,
            error: None,
            started_at: Timestamp::now().to_rfc3339(),
            completed_at: None,
            duration_secs: None,
            pid: None,
            owner_pid: Some(std::process::id()),
            owner_instance: Some(model::process_instance_token().to_string()),
            detached: false,
            notify,
            wake,
            progress: None,
            event_history: Vec::new(),
            stall_wake_seconds: None,
            tool_call_id: tool_call_id_owned.clone(),
            command: command_owned.clone(),
            cwd: cwd_owned.clone(),
        };
        if let Ok(json) = serde_json::to_string_pretty(&initial_status)
            && let Err(err) = write_status_json_blocking(&status_path, &json)
        {
            crate::logging::warn(&format!(
                "background task {task_id} status {} could not be written: {err}",
                status_path.display()
            ));
        }
        Self::publish_task_started_activity(&task_id, tool_name, display_name.as_deref(), session_id, notify);

        let output_path_clone = output_path.clone();
        let status_path_clone = status_path.clone();
        let task_id_clone = task_id.clone();
        let tool_name_owned = tool_name.to_string();
        let session_id_owned = session_id.to_string();
        let started_at = Instant::now();
        let started_at_rfc3339 = initial_status.started_at.clone();
        let display_name_owned = initial_status.display_name.clone();
        let (delivery_flags_tx, delivery_flags_rx) = watch::channel((notify, wake));
        let tasks_for_prune = Arc::clone(&self.tasks);
        let finalizer = Arc::clone(&self.finalizer);
        let (registered_tx, registered_rx) = tokio::sync::oneshot::channel::<()>();

        let wrapper_handle = tokio::spawn(async move {
            let tool_result = handle.await;
            let duration_secs = started_at.elapsed().as_secs_f64();

            let (status, exit_code, error, output_text) = match tool_result {
                Ok(Ok(output)) => (BackgroundTaskStatus::Completed, Some(0), None, output.output),
                Ok(Err(e)) => (BackgroundTaskStatus::Failed, None, Some(e.to_string()), e.to_string()),
                Err(e) => (
                    BackgroundTaskStatus::Failed,
                    None,
                    Some(e.to_string()),
                    format!("Task panicked: {}", e),
                ),
            };

            write_adopted_output(&output_path_clone, &task_id_clone, &output_text).await;

            let (notify_flag, wake_flag) = *delivery_flags_rx.borrow();
            let prior_status = read_prior_status(&status_path_clone).await;
            let prior_progress = prior_status.as_ref().and_then(|status| status.progress.clone());
            let prior_event_history = prior_status.map(|status| status.event_history).unwrap_or_else(Vec::new);

            let mut final_status = TaskStatusFile {
                task_id: task_id_clone.clone(),
                tool_name: tool_name_owned.clone(),
                display_name: display_name_owned.clone(),
                session_id: session_id_owned.clone(),
                status: status.clone(),
                exit_code,
                error: error.clone(),
                started_at: started_at_rfc3339,
                completed_at: Some(Timestamp::now().to_rfc3339()),
                duration_secs: Some(duration_secs),
                pid: None,
                owner_pid: Some(std::process::id()),
                owner_instance: Some(model::process_instance_token().to_string()),
                detached: false,
                notify: notify_flag,
                wake: wake_flag,
                progress: prior_progress,
                event_history: prior_event_history,
                stall_wake_seconds: None,
                tool_call_id: tool_call_id_owned,
                command: command_owned,
                cwd: cwd_owned,
            };
            push_task_event(
                &mut final_status,
                terminal_event_record(status.clone(), exit_code, error.as_deref()),
            );
            if let Ok(json) = serde_json::to_string_pretty(&final_status) {
                write_status_json(&status_path_clone, &json).await;
            }
            finalizer.send_once(&final_status, false);

            // Prune the live-map entry only after the terminal status file is
            // persisted (and after registration below, so instant completions
            // cannot race the insert and leave a phantom entry).
            if let Err(err) = registered_rx.await {
                crate::logging::warn(&format!(
                    "adopted background task {task_id_clone} registered without a registration handle: {err}"
                ));
            }
            tasks_for_prune.write().await.remove(&task_id_clone);

            let output_preview = if output_text.len() > 500 {
                format!("{}...", crate::util::truncate_str(&output_text, 500))
            } else {
                output_text
            };

            Bus::global().publish(BusEvent::BackgroundTaskCompleted(BackgroundTaskCompleted {
                task_id: task_id_clone,
                tool_name: tool_name_owned,
                display_name: display_name_owned,
                session_id: session_id_owned,
                status: status.clone(),
                exit_code,
                output_preview,
                output_file: output_path_clone,
                duration_secs,
                notify: notify_flag,
                wake: wake_flag,
            }));

            Ok(TaskResult {
                exit_code,
                error,
                status: Some(status),
            })
        });

        let running_task = RunningTask {
            task_id: task_id.clone(),
            tool_name: tool_name.to_string(),
            display_name: None,
            session_id: session_id.to_string(),
            status_path: status_path.clone(),
            started_at,
            started_at_rfc3339: initial_status.started_at.clone(),
            delivery_flags: delivery_flags_tx,
            handle: wrapper_handle,
        };

        self.tasks.write().await.insert(task_id.clone(), running_task);
        if registered_tx.send(()).is_err() {
            crate::logging::warn(&format!(
                "adopted background task {task_id} finished before its registration completed"
            ));
        }

        BackgroundTaskInfo {
            task_id,
            output_file: output_path,
            status_file: status_path,
        }
    }

    pub(super) async fn finalize_detached_status_if_needed(
        &self,
        status: TaskStatusFile,
        status_path: &std::path::Path,
    ) -> TaskStatusFile {
        self.finalize_detached_status_with_exit(status, status_path, None).await
    }

    pub(super) async fn finalize_detached_status_with_exit(
        &self,
        mut status: TaskStatusFile,
        status_path: &std::path::Path,
        already_reaped_exit: Option<i32>,
    ) -> TaskStatusFile {
        if status.status != BackgroundTaskStatus::Running || !status.detached {
            return status;
        }

        let Some(pid) = status.pid else {
            return status;
        };

        let reaped_exit = match already_reaped_exit.or_else(|| self.reaper.take_pre_reaped(pid)) {
            Some(code) => Some(code),
            None => match horon_agent_platform::try_reap_child_process(pid) {
                Ok(exit) => exit,
                Err(err) => {
                    crate::logging::warn(&format!(
                        "background task {} pid {pid} could not be reaped: {err}",
                        status.task_id
                    ));
                    None
                }
            },
        };

        if reaped_exit.is_none() && horon_agent_platform::is_process_running(pid) {
            return status;
        }

        self.reaper.untrack_pid(pid);

        let output_path = self.output_path_for(&status.task_id);
        let output = read_task_output(&output_path, &status.task_id).await;
        let exit_code = reaped_exit.or_else(|| Self::parse_exit_code_from_output(&output));
        let completed_at = Timestamp::now();
        let duration_secs = elapsed_secs(&status.started_at, completed_at);
        let final_status = if matches!(exit_code, Some(0)) {
            BackgroundTaskStatus::Completed
        } else {
            BackgroundTaskStatus::Failed
        };
        let final_error = if matches!(final_status, BackgroundTaskStatus::Failed) {
            Some(match exit_code {
                Some(code) => format!("Command exited with code {}", code),
                None => "Detached command exited without a readable exit code".to_string(),
            })
        } else {
            None
        };

        status.status = final_status.clone();
        status.exit_code = exit_code;
        status.error = final_error.clone();
        status.completed_at = Some(completed_at.to_rfc3339());
        status.duration_secs = duration_secs;
        status.pid = Some(pid);
        push_task_event(
            &mut status,
            terminal_event_record(final_status.clone(), exit_code, final_error.as_deref()),
        );

        self.write_status_file(status_path, &status).await;
        self.emit_finalized(&status, false);

        let output_preview = if output.len() > 500 {
            format!("{}...", crate::util::truncate_str(&output, 500))
        } else {
            output
        };
        Bus::global().publish(BusEvent::BackgroundTaskCompleted(BackgroundTaskCompleted {
            task_id: status.task_id.clone(),
            tool_name: status.tool_name.clone(),
            display_name: status.display_name.clone(),
            session_id: status.session_id.clone(),
            status: final_status,
            exit_code,
            output_preview,
            output_file: output_path,
            duration_secs: duration_secs.unwrap_or(0.0),
            notify: status.notify,
            wake: status.wake,
        }));

        status
    }

    /// True when a non-detached `Running` status file provably belongs to a
    /// process image that no longer exists, so no future can ever finalize it.
    ///
    /// Rules, deliberately conservative because the task dir is shared by
    /// every horon-agent process of this user:
    /// - Terminal and detached files are never orphans here (detached
    ///   reconciliation is `finalize_detached_status_if_needed`), and neither
    ///   is a file whose child process still runs.
    /// - Files owned by this exact process image are never orphans: the
    ///   initial status file is written before the task lands in the live
    ///   map, so "Running + not in map + my instance" can simply mean the
    ///   task is still bootstrapping.
    /// - Files owned by this PID but a different instance token are orphans:
    ///   an exec-based reload replaced the process image, so the owning
    ///   future is gone even though the PID matches.
    /// - Files owned by another PID are orphans only once that process is
    ///   dead.
    /// - Files without owner metadata (written by older builds) are left
    ///   alone.
    pub(super) fn status_is_reconcilable_orphan(status: &TaskStatusFile) -> bool {
        Self::owner_is_gone(status) && !status.pid.is_some_and(horon_agent_platform::is_process_running)
    }

    /// Whether the command of a task still runs although its server is gone.
    pub(super) fn outlived_its_owner(status: &TaskStatusFile) -> bool {
        Self::owner_is_gone(status) && status.pid.is_some_and(horon_agent_platform::is_process_running)
    }

    fn owner_is_gone(status: &TaskStatusFile) -> bool {
        if status.status != BackgroundTaskStatus::Running || status.detached {
            return false;
        }
        let Some(owner_pid) = status.owner_pid else {
            return false;
        };
        if status.owner_instance.as_deref() == Some(model::process_instance_token()) {
            return false;
        }
        owner_pid == std::process::id() || !horon_agent_platform::is_process_running(owner_pid)
    }

    /// Finalize an orphaned non-detached `Running` status file as `Failed`.
    ///
    /// The owning process's task future died with the process (crash or
    /// exec-based server reload), so without this the file reads `Running`
    /// forever: `wait list`/`wait status` show a phantom task and `wait action=wait`
    /// blocks until its timeout.
    pub(super) async fn finalize_orphaned_status_if_needed(
        &self,
        mut status: TaskStatusFile,
        status_path: &std::path::Path,
    ) -> TaskStatusFile {
        if !Self::status_is_reconcilable_orphan(&status) {
            return status;
        }
        // Belt and braces: never rewrite a task this process is executing.
        if self.is_live_task(&status.task_id) {
            return status;
        }

        let completed_at = Timestamp::now();
        let duration_secs = elapsed_secs(&status.started_at, completed_at);
        let error = "Task orphaned: the owning server process exited (reloaded or crashed) before the task finished"
            .to_string();
        status.status = BackgroundTaskStatus::Failed;
        status.exit_code = None;
        status.error = Some(error.clone());
        status.completed_at = Some(completed_at.to_rfc3339());
        status.duration_secs = duration_secs;
        push_task_event(
            &mut status,
            terminal_event_record(BackgroundTaskStatus::Failed, None, Some(&error)),
        );
        self.write_status_file(status_path, &status).await;
        self.emit_finalized(&status, false);
        crate::logging::info(&format!(
            "background task {} ended with its server process",
            status.task_id
        ));

        let output_path = self.output_path_for(&status.task_id);
        let output = read_task_output(&output_path, &status.task_id).await;
        let output_preview = if output.len() > 500 {
            format!("{}...", crate::util::truncate_str(&output, 500))
        } else {
            output
        };
        Bus::global().publish(BusEvent::BackgroundTaskCompleted(BackgroundTaskCompleted {
            task_id: status.task_id.clone(),
            tool_name: status.tool_name.clone(),
            display_name: status.display_name.clone(),
            session_id: status.session_id.clone(),
            status: BackgroundTaskStatus::Failed,
            exit_code: None,
            output_preview,
            output_file: output_path,
            duration_secs: duration_secs.unwrap_or(0.0),
            notify: status.notify,
            wake: status.wake,
        }));

        status
    }
}
