//! Behavioral integration tests for `mnemopi` (SQLite BEAM + FTS5 + scoping +
//! preview clipping + `memory_edit` + embedding fallback) and `hindsight`
//! (loopback HTTP server + durable outbox + quarantine + mental models + LCS diff).

use horon_agent_base::config::Config;
use std::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvHomeGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    prev_home: Option<std::ffi::OsString>,
}

impl EnvHomeGuard {
    fn new() -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().expect("temp HORON_HOME");
        let prev_home = std::env::var_os("HORON_HOME");
        horon_agent_base::env::set_var("HORON_HOME", dir.path());
        Config::invalidate_cache();
        Self {
            _lock: lock,
            _dir: dir,
            prev_home,
        }
    }
}

impl Drop for EnvHomeGuard {
    fn drop(&mut self) {
        match self.prev_home.take() {
            Some(prev) => horon_agent_base::env::set_var("HORON_HOME", prev),
            None => horon_agent_base::env::remove_var("HORON_HOME"),
        }
        Config::invalidate_cache();
    }
}

#[path = "memory_mnemopi_hindsight/hindsight_cases.rs"]
mod hindsight_cases;
#[path = "memory_mnemopi_hindsight/mnemopi_cases.rs"]
mod mnemopi_cases;
