//! The trusted project override for the memory backend.
//!
//! A checkout may pin `[memory] backend` in `.horon/memory.toml`. These tests
//! drive the two behaviours that boundary has: the file is read only while the
//! workspace trust store holds a decision for its exact bytes, and it can carry
//! nothing but the backend choice, so server addresses and credentials stay in
//! the user's own configuration.

use std::ffi::OsString;
use std::sync::MutexGuard;

use super::{SessionMemoryContext, parse_project_memory};
use crate::config::{Config, MemoryBackendKind};

/// One session's memory context in `dir`.
fn context(dir: &std::path::Path) -> SessionMemoryContext {
    SessionMemoryContext {
        session_id: "session".to_string(),
        parent_session_id: None,
        working_dir: Some(dir.to_string_lossy().into_owned()),
        is_protocol_mode: false,
        memory_enabled: true,
        backend_override: None,
        ephemeral: false,
    }
}

/// Serializes the process environment and restores the memory keys these tests
/// clear.
struct EnvGuard {
    saved: Vec<(&'static str, Option<OsString>)>,
    // Declared last so the lock is released after `Drop` restores the variables.
    _lock: MutexGuard<'static, ()>,
}

impl EnvGuard {
    /// Point the memory store and the trust store at `home`, and clear the
    /// selections that would outrank a project file.
    fn install(home: &std::path::Path) -> Self {
        let lock = crate::storage::lock_test_env();
        let mut saved = Vec::new();
        for key in [
            "HORON_AGENT_MEMORY_BACKEND",
            "OMP_MEMORY_BACKEND",
            crate::workspace_trust::TRUST_ENV,
            "HORON_HOME",
        ] {
            saved.push((key, std::env::var_os(key)));
            crate::env::remove_var(key);
        }
        crate::env::set_var("HORON_HOME", home);
        crate::workspace_trust::set_cli_trust_workspace(false);
        Self { saved, _lock: lock }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        crate::workspace_trust::set_cli_trust_workspace(false);
        for (key, value) in self.saved.drain(..) {
            match value {
                Some(value) => crate::env::set_var(key, value),
                None => crate::env::remove_var(key),
            }
        }
    }
}

#[test]
fn a_project_file_carries_only_the_backend() {
    assert_eq!(
        parse_project_memory(b"[memory]\nbackend = \"mnemopi\"\n").expect("a valid project file"),
        Some(MemoryBackendKind::Mnemopi)
    );
    assert_eq!(
        parse_project_memory(b"[memory]\nbackend = \"off\"\n").expect("a valid project file"),
        Some(MemoryBackendKind::Off)
    );
    // A value the backend list does not name is refused, not defaulted.
    assert!(parse_project_memory(b"[memory]\nbackend = \"remote\"\n").is_err());
    // A repository cannot move the server address or its token into its own file.
    assert!(
        parse_project_memory(b"[memory]\nbackend = \"hindsight\"\n[hindsight]\napi_url = \"http://example.invalid\"\n")
            .is_err()
    );
    assert!(parse_project_memory(b"[hindsight]\napi_url = \"http://example.invalid\"\n").is_err());
    assert!(parse_project_memory(b"backend = \"local\"\n").is_err());
    // A file without a choice is valid and selects nothing.
    assert_eq!(parse_project_memory(b"[memory]\n").expect("a valid project file"), None);
}

#[test]
fn a_project_backend_applies_only_while_the_workspace_is_trusted() {
    let home = tempfile::tempdir().expect("home directory");
    let _env = EnvGuard::install(home.path());
    let _trust_file = crate::workspace_trust::set_trust_file_for_tests(home.path().join("workspace-trust.json"));
    let project = tempfile::tempdir().expect("project directory");
    let memory_file = project.path().join(".horon/memory.toml");
    std::fs::create_dir_all(memory_file.parent().expect("parent")).expect("create the project directory");
    std::fs::write(&memory_file, "[memory]\nbackend = \"mnemopi\"\n").expect("write the project memory file");

    let config = Config::default();
    let session = context(project.path());

    // Nothing is trusted yet, so a fresh home keeps memory off.
    assert_eq!(session.effective_backend(&config), MemoryBackendKind::Off);

    crate::workspace_trust::trust_for_tests(project.path());
    assert_eq!(session.effective_backend(&config), MemoryBackendKind::Mnemopi);

    // Editing the file after the decision asks again: the old bytes stay ignored.
    std::fs::write(&memory_file, "[memory]\nbackend = \"local\"\n").expect("rewrite the project memory file");
    assert_eq!(session.effective_backend(&config), MemoryBackendKind::Off);

    crate::workspace_trust::trust_for_tests(project.path());
    assert_eq!(session.effective_backend(&config), MemoryBackendKind::Local);

    // A session switch outranks the project file.
    let mut overridden = session.clone();
    overridden.backend_override = Some(MemoryBackendKind::Off);
    assert_eq!(overridden.effective_backend(&config), MemoryBackendKind::Off);

    // A protocol client that never opted in stays off, whatever the repository says.
    let mut protocol = session.clone();
    protocol.is_protocol_mode = true;
    assert_eq!(protocol.effective_backend(&config), MemoryBackendKind::Off);
    let mut opted_in = config.clone();
    opted_in.memory.protocol_enabled = true;
    assert_eq!(protocol.effective_backend(&opted_in), MemoryBackendKind::Local);

    // The session off switch still wins over everything.
    let mut disabled = session.clone();
    disabled.memory_enabled = false;
    assert_eq!(disabled.effective_backend(&config), MemoryBackendKind::Off);
}
