//! Wake-ups for an agent whose process is not the daemon.
//!
//! The daemon hands the end of background work to the session that started it
//! (`server/background_tasks.rs`). `horon run` and `horon repl` drive their agent
//! themselves, so [`ProcessWakes`] does the same for that one session: a result
//! that arrives while a turn runs goes into it at the next step boundary, as a
//! soft interrupt, and one that is still due when the model ends its answer
//! becomes the prompt of a further turn.

use super::Agent;
use crate::bus::{BackgroundTaskCompleted, BackgroundTaskStatus, Bus, BusEvent, QueuedInputKind};
use crate::terminal_eprintln as eprintln;
use horon_agent_agent_runtime::{SoftInterruptMessage, SoftInterruptQueue, SoftInterruptSource};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::broadcast::{Receiver, error::RecvError};
use tokio::sync::{Notify, mpsc, oneshot};

/// Longest a process stays open, over all its waits, for work its agent asked to
/// be woken by, when the caller set no limit of its own.
const MAX_WAIT: Duration = Duration::from_secs(30 * 60);

/// How often a wait looks at the status files: a detached job ends without an
/// event in this process.
const POLL: Duration = Duration::from_secs(1);

/// Bytes of a swarm result that go into its wake. Other work shows a short
/// preview, but the reports are what a swarm wait is for.
const SWARM_RESULT_BYTES: usize = 16 * 1024;

/// Delivers the wakes of one agent for as long as this value lives.
pub struct ProcessWakes {
    inbox: Arc<Inbox>,
    listener: tokio::task::JoinHandle<()>,
    /// Asks the listener to answer once it handled every event published so far.
    caught_up: mpsc::UnboundedSender<oneshot::Sender<()>>,
    /// What is left of [`MAX_WAIT`]; `None` when the caller stops the process.
    patience: Option<Duration>,
}

struct Inbox {
    session_id: String,
    /// The queue the agent reads. `clear` gives the agent a new one.
    queue: Mutex<SoftInterruptQueue>,
    /// Ended tasks whose wake was handed over, so that the event and the status
    /// file of one end do not both deliver it.
    ended: Mutex<HashSet<String>>,
    /// Tasks whose stall watchdog fired: it owes no other wake until then.
    stalled: Mutex<HashSet<String>>,
    arrived: Notify,
}

impl ProcessWakes {
    /// Start delivering to `agent`. `limited` says that the caller stops the
    /// process by itself (`--max-time`), so waiting needs no limit here.
    pub fn start(agent: &Agent, limited: bool) -> Self {
        crate::tool::wake_note::mark_standalone_process();
        let inbox = Arc::new(Inbox {
            session_id: agent.session_id().to_string(),
            queue: Mutex::new(agent.soft_interrupt_queue()),
            ended: Mutex::default(),
            stalled: Mutex::default(),
            arrived: Notify::new(),
        });
        let (caught_up, questions) = mpsc::unbounded_channel();
        let listener = tokio::spawn(listen(Arc::clone(&inbox), Bus::global().subscribe(), questions));
        Self {
            inbox,
            listener,
            caught_up,
            patience: (!limited).then_some(MAX_WAIT),
        }
    }

    /// Follow the queue of `agent`, which `clear` replaces.
    pub(super) fn follow(&self, agent: &Agent) {
        *lock(&self.inbox.queue) = agent.soft_interrupt_queue();
    }

    /// The prompt of the next turn: wait for the work the agent asked to be woken
    /// by. `None` when there is none left, or the wait took too long.
    ///
    /// Work without `wake` never holds the process, which would otherwise stay
    /// open for good on a development server.
    pub async fn next(&mut self) -> Option<String> {
        let mut announced = false;
        loop {
            let started = Instant::now();
            let arrived = self.inbox.arrived.notified();
            let awaited = self.inbox.awaited().await;
            // What is no longer awaited was published before this, so it is in the
            // queue once the listener has caught up.
            let (answer, handled) = oneshot::channel();
            if self.caught_up.send(answer).is_ok() && handled.await.is_err() {
                return None;
            }
            if let Some(text) = self.inbox.take().await {
                return Some(text);
            }
            if awaited.is_empty() {
                return None;
            }
            if self.patience.is_some_and(|left| left.is_zero()) {
                eprintln!("Stopped waiting for {}.", awaited.join(", "));
                return None;
            }
            if !announced {
                announced = true;
                eprintln!(
                    "Waiting for {}: the agent goes on with the result. Ctrl-C ends the run.",
                    awaited.join(", ")
                );
            }
            tokio::select! {
                () = arrived => {}
                () = tokio::time::sleep(POLL) => {}
            }
            self.patience = self.patience.map(|left| left.saturating_sub(started.elapsed()));
        }
    }

    /// Wait, however long, for a wake that starts a turn of its own.
    pub(super) async fn arrival(&self) -> String {
        loop {
            let arrived = self.inbox.arrived.notified();
            if let Some(text) = self.inbox.take().await {
                return text;
            }
            arrived.await;
        }
    }
}

impl Drop for ProcessWakes {
    fn drop(&mut self) {
        self.listener.abort();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn listen(
    inbox: Arc<Inbox>,
    mut events: Receiver<BusEvent>,
    mut questions: mpsc::UnboundedReceiver<oneshot::Sender<()>>,
) {
    loop {
        let event = tokio::select! {
            biased;
            event = events.recv() => event,
            Some(question) = questions.recv() => {
                if question.send(()).is_err() {
                    crate::logging::debug("A cancelled wait for background work was answered");
                }
                continue;
            }
        };
        match event {
            Ok(BusEvent::BackgroundTaskCompleted(task)) if task.session_id == inbox.session_id => {
                inbox.ended(task).await;
            }
            Ok(BusEvent::BackgroundTaskStalled(task)) if task.session_id == inbox.session_id => {
                lock(&inbox.stalled).insert(task.task_id.clone());
                inbox.push(wake_message(crate::message::format_background_task_stalled_markdown(
                    &task,
                )));
            }
            Ok(BusEvent::MonitorWake { session_id, message }) if session_id == inbox.session_id => {
                inbox.push(message);
            }
            // A wait reads the end of a task it did not hear of from its file.
            Ok(_) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => return,
        }
    }
}

fn wake_message(content: String) -> SoftInterruptMessage {
    SoftInterruptMessage {
        content,
        images: Vec::new(),
        urgent: false,
        source: SoftInterruptSource::BackgroundTask,
        client_id: None,
        input_id: None,
    }
}

impl Inbox {
    fn push(&self, message: SoftInterruptMessage) {
        let queue = lock(&self.queue).clone();
        if let Ok(mut pending) = queue.lock() {
            pending.push(message);
        }
        queue.observe();
        Bus::global().publish(BusEvent::SessionInputQueued {
            session_id: self.session_id.clone(),
            kind: QueuedInputKind::Interrupt,
        });
        self.arrived.notify_one();
    }

    async fn ended(&self, mut task: BackgroundTaskCompleted) {
        if !lock(&self.ended).insert(task.task_id.clone()) {
            return;
        }
        if task.notify {
            eprintln!("{}", crate::message::background_task_status_notice(&task));
        }
        if !task.wake {
            return;
        }
        if task.tool_name == "swarm"
            && let Ok(output) = tokio::fs::read_to_string(&task.output_file).await
        {
            task.output_preview = crate::util::truncate_str(&output, SWARM_RESULT_BYTES).to_string();
        }
        self.push(wake_message(
            crate::message::format_background_task_notification_markdown(&task),
        ));
    }

    /// The work that still owes this session a wake. An end nobody announced is
    /// handed over here.
    async fn awaited(&self) -> Vec<String> {
        let manager = crate::background::global();
        let mut awaited = crate::tool::awaited_monitors(&self.session_id);
        for task in manager.list_local_for_session(&self.session_id).await {
            if task.status == BackgroundTaskStatus::Running {
                let watched = task.stall_wake_seconds.is_some() && !lock(&self.stalled).contains(&task.task_id);
                if task.wake || watched {
                    let label =
                        crate::message::background_task_display_label(&task.tool_name, task.display_name.as_deref());
                    awaited.push(format!("{label} ({})", task.task_id));
                }
            } else if task.wake && !lock(&self.ended).contains(&task.task_id) {
                self.ended(manager.completion_event(task).await).await;
            }
        }
        awaited
    }

    /// Take the queued wakes as one prompt.
    async fn take(&self) -> Option<String> {
        let queue = lock(&self.queue).clone();
        let wakes: Vec<SoftInterruptMessage> = match queue.lock() {
            Ok(mut pending) => pending
                .extract_if(.., |message| message.source == SoftInterruptSource::BackgroundTask)
                .collect(),
            Err(_) => return None,
        };
        if wakes.is_empty() {
            return None;
        }
        let accepted: Vec<String> = wakes.iter().filter_map(|wake| wake.input_id.clone()).collect();
        if !accepted.is_empty() {
            crate::durable_input_runtime::settle(&self.session_id, accepted).await;
        }
        let texts: Vec<String> = wakes.into_iter().map(|wake| wake.content).collect();
        Some(texts.join("\n\n"))
    }
}
