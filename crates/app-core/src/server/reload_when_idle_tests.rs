use super::*;
use crate::server::SwarmMember;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use tokio::sync::{RwLock, mpsc};

fn member(session_id: &str, status: &str) -> SwarmMember {
    let (event_tx, _event_rx) = mpsc::unbounded_channel();
    SwarmMember {
        session_id: session_id.to_string(),
        event_tx,
        event_txs: HashMap::new(),
        working_dir: None,
        swarm_id: None,
        swarm_enabled: false,
        status: status.to_string(),
        detail: None,
        task_label: None,
        friendly_name: None,
        report_back_to_session_id: None,
        latest_completion_report: None,
        role: "agent".to_string(),
        joined_at: Instant::now(),
        last_status_change: Instant::now(),
        is_headless: false,
        output_tail: None,
        todo_progress: None,
        todo_items: Vec::new(),
        runtime: crate::protocol::SwarmMemberRuntime::default(),
    }
}

struct Server {
    update: Notify,
    clients: RwLock<usize>,
    sessions: RwLock<HashMap<String, ()>>,
    members: RwLock<HashMap<String, SwarmMember>>,
    jobs: BackgroundTaskManager,
    ambient_work: RwLock<()>,
    _dir: tempfile::TempDir,
}

impl Server {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self {
            update: Notify::new(),
            clients: RwLock::new(0),
            sessions: RwLock::default(),
            members: RwLock::default(),
            ambient_work: RwLock::new(()),
            jobs: BackgroundTaskManager::with_output_dir(dir.path().to_path_buf()),
            _dir: dir,
        }
    }

    fn idle(&self) -> bool {
        try_idle(
            &self.clients,
            &self.sessions,
            &self.members,
            &self.jobs,
            &self.ambient_work,
        )
        .is_some()
    }

    async fn wait(&self) -> impl Send + '_ {
        wait_for_update(
            &self.update,
            &self.clients,
            &self.sessions,
            &self.members,
            &self.jobs,
            &self.ambient_work,
        )
        .await
    }
}

#[tokio::test(start_paused = true)]
async fn reload_when_idle_waits_for_the_running_turn_to_end() {
    let server = Server::new();
    server.members.write().await.insert("a".into(), member("a", "running"));
    server.update.notify_one();
    let wait = server.wait();
    tokio::pin!(wait);
    assert!(tokio::time::timeout(Duration::from_secs(5), &mut wait).await.is_err());
    server.members.write().await.clear();
    let _idle = tokio::time::timeout(Duration::from_secs(4), wait).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn reload_when_idle_ignores_an_idle_gap_shorter_than_the_settle_window() {
    let server = Server::new();
    server.update.notify_one();
    let wait = server.wait();
    tokio::pin!(wait);
    assert!(tokio::time::timeout(Duration::from_secs(2), &mut wait).await.is_err());
    *server.clients.write().await = 1;
    assert!(tokio::time::timeout(Duration::from_secs(5), &mut wait).await.is_err());
    *server.clients.write().await = 0;
    assert!(tokio::time::timeout(Duration::from_secs(2), &mut wait).await.is_err());
    let _idle = tokio::time::timeout(Duration::from_secs(2), wait).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_unattended_session_blocks_reload_and_new_admission_waits_for_handoff() {
    let server = Server::new();
    server.sessions.write().await.insert("worker".into(), ());
    server.update.notify_one();
    let wait = server.wait();
    tokio::pin!(wait);
    assert!(tokio::time::timeout(Duration::from_secs(5), &mut wait).await.is_err());
    server.sessions.write().await.clear();
    let idle = tokio::time::timeout(Duration::from_secs(4), wait).await.unwrap();
    assert!(server.clients.try_write().is_err());
    assert!(server.sessions.try_write().is_err());
    drop(idle);
    assert!(server.clients.try_write().is_ok());
    assert!(server.sessions.try_write().is_ok());
}

#[tokio::test(start_paused = true)]
async fn long_running_jobs_block_idle_exit_and_reload_without_a_deadline() {
    let server = Server::new();
    let (finish, finished) = tokio::sync::oneshot::channel();
    server
        .jobs
        .spawn("bash", "detached", move |_| async move {
            finished.await?;
            Ok(crate::background::TaskResult::completed(Some(0)))
        })
        .await
        .unwrap();
    server.update.notify_one();
    let wait = server.wait();
    tokio::pin!(wait);
    assert!(tokio::time::timeout(Duration::from_secs(1), &mut wait).await.is_err());
    tokio::time::advance(Duration::from_secs(7201)).await;
    assert!(!server.idle());
    assert!(tokio::time::timeout(Duration::from_secs(5), &mut wait).await.is_err());
    finish.send(()).unwrap();
    // Finalization includes real filesystem I/O, which needs wall time.
    tokio::time::resume();
    let _idle = tokio::time::timeout(Duration::from_secs(10), wait).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn scheduled_work_outside_the_session_table_keeps_the_daemon_alive() {
    let server = Server::new();
    let work = server.ambient_work.read().await;
    assert!(!server.idle());
    drop(work);
    assert!(server.idle());
}

#[tokio::test(start_paused = true)]
async fn repeated_requests_activate_once_after_the_last_client_leaves() {
    let server = Server::new();
    *server.clients.write().await = 1;
    server.update.notify_one();
    let wait = server.wait();
    tokio::pin!(wait);
    assert!(tokio::time::timeout(Duration::from_secs(4), &mut wait).await.is_err());
    server.update.notify_one();
    *server.clients.write().await = 0;
    drop(tokio::time::timeout(Duration::from_secs(4), wait).await.unwrap());
    assert!(
        tokio::time::timeout(Duration::from_secs(5), server.wait())
            .await
            .is_err()
    );
}
