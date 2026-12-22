//! Durable `agent://` results: the write-through, the cold-cache fallback, the
//! redaction, and the deletion that follows the owning session.

use super::*;
use serde_json::json;
use std::ffi::OsString;
use std::sync::MutexGuard;

/// An isolated store home, restored on drop.
struct StoreSandbox {
    dir: tempfile::TempDir,
    _guard: MutexGuard<'static, ()>,
    previous: Option<OsString>,
}

impl StoreSandbox {
    fn new() -> Self {
        let guard = crate::storage::lock_test_env();
        let dir = tempfile::TempDir::new().expect("temp home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", dir.path());
        crate::storage::create_store_dir(&dir.path().join("sessions"), false).expect("sessions dir");
        Self {
            dir,
            _guard: guard,
            previous,
        }
    }

    /// A parent that is stored, which a session without a message is not.
    fn parent(&self, session_id: &str) {
        let mut session = crate::session::Session::create_with_id(session_id.to_string(), None, None);
        session.add_message(
            crate::message::Role::User,
            vec![crate::message::ContentBlock::Text {
                text: "look into it".into(),
                cache_control: None,
            }],
        );
        session.save().expect("save the parent session");
    }

    fn stored(&self, parent_id: &str, child_id: &str, extension: &str) -> std::path::PathBuf {
        self.dir
            .path()
            .join("sessions")
            .join(parent_id)
            .join(STORED_DIR)
            .join(format!("{child_id}.{extension}"))
    }
}

impl Drop for StoreSandbox {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(previous) => crate::env::set_var("HORON_HOME", previous),
            None => crate::env::remove_var("HORON_HOME"),
        }
    }
}

#[test]
fn the_stored_copy_is_redacted() {
    let sandbox = StoreSandbox::new();
    sandbox.parent("parent_secret");
    let secret = "ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123";
    publish_completed(
        "child_secret",
        "parent_secret",
        &format!("the token is {secret}"),
        Some(json!({"token": secret})),
    )
    .expect("publish");

    let text = std::fs::read_to_string(sandbox.stored("parent_secret", "child_secret", "md")).expect("stored text");
    assert!(!text.contains(secret), "the stored text must not carry the secret");
    let details =
        std::fs::read_to_string(sandbox.stored("parent_secret", "child_secret", "json")).expect("stored details");
    assert!(
        !details.contains(secret),
        "the stored details must not carry the secret"
    );

    reset_for_test();
    assert!(!read("child_secret", "parent_secret").expect("read").contains(secret));
}

#[test]
fn a_child_id_cannot_escape_the_result_directory() {
    assert!(!is_path_safe(""));
    assert!(!is_path_safe("."));
    assert!(!is_path_safe(".."));
    assert!(!is_path_safe("../escape"));
    assert!(!is_path_safe("nested/id"));
    assert!(is_path_safe("child-123_a.b"));
}

#[test]
fn a_child_with_no_owning_session_is_not_kept() {
    let _sandbox = StoreSandbox::new();
    publish_running("child_unowned_running", "", "running");
    publish_completed("child_unowned_done", "", "the coordinator's own report", None)
        .expect("a member with no report-back session is not an error");
    publish_failed("child_unowned_failed", "", "failed", "boom");

    assert!(
        children_snapshot("").is_empty(),
        "no session can read an unowned child, so the cache must not keep one"
    );
    assert_eq!(accounted_bytes_for_test("child_unowned_done"), None);
}
