use super::*;
use crate::server::SwarmMember;
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::RwLock;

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
