//! A child's shared context: what is stored, copied, rendered and refused.

use super::{check_outbound, clear, copy, load, path, render, save, validate};
use crate::storage;
use horon_agent_config_types::SecretsMode;

/// A credential shape the secret table recognizes.
const SECRET: &str = "sk-proj-abcdefghijklmnopqrstuvwxyz012345";

/// A sandboxed `HORON_HOME`, so a test never touches the real store.
struct Sandbox {
    dir: tempfile::TempDir,
    _guard: std::sync::MutexGuard<'static, ()>,
    previous: Option<std::ffi::OsString>,
}

impl Sandbox {
    fn new() -> Self {
        let guard = storage::lock_test_env();
        let dir = tempfile::tempdir().expect("sandbox home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", dir.path());
        Self {
            dir,
            _guard: guard,
            previous,
        }
    }

    fn file(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join("spawn-context").join(name)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(previous) => crate::env::set_var("HORON_HOME", previous),
            None => crate::env::remove_var("HORON_HOME"),
        }
    }
}

#[test]
fn a_session_id_that_could_leave_the_directory_is_refused() {
    let sandbox = Sandbox::new();
    for id in ["", "..", "../escape", "a/b", "a\\b", ".hidden", "a b"] {
        assert!(path(id).is_err(), "{id:?} must not name a context file");
        assert!(save(id, "text").is_err(), "{id:?} must not be written");
        assert!(load(id).is_err(), "{id:?} must not be read");
        assert!(clear(id).is_err(), "{id:?} must not be removed");
        assert!(copy(id, "child").is_err(), "{id:?} must not be copied from");
    }
    assert!(!sandbox.dir.path().join("escape.md").exists());
    assert_eq!(
        path("session_ok-1").expect("a store id"),
        sandbox.file("session_ok-1.md")
    );
}

#[test]
fn block_refuses_the_spawn_and_the_request_of_a_secret_context() {
    let _sandbox = Sandbox::new();
    let session_id = "blocked-child";
    let context = format!("OPENAI_API_KEY={SECRET}");

    let spawn = validate(Some(&context), SecretsMode::Block).expect_err("the spawn is refused");
    assert!(spawn.to_string().starts_with("SECRET_BLOCK: "), "{spawn}");
    assert!(!spawn.to_string().contains(SECRET), "{spawn}");

    save(session_id, &context).expect("a context stored before block mode");
    let error = render(session_id, SecretsMode::Block).expect_err("the section is withheld");
    assert!(!error.to_string().contains(SECRET), "{error}");
    let refusal = check_outbound(session_id, SecretsMode::Block).expect_err("the request is refused");
    assert!(refusal.to_string().starts_with("SECRET_BLOCK: "), "{refusal}");
    check_outbound("another-session", SecretsMode::Block).expect("other sessions send");

    clear(session_id).expect("clear");
    check_outbound(session_id, SecretsMode::Block).expect("a cleared context blocks nothing");
}
