use super::*;
use std::ffi::OsString;

pub(super) fn lock_env() -> std::sync::MutexGuard<'static, ()> {
    crate::storage::lock_test_env()
}

pub(super) struct EnvVarGuard {
    key: &'static str,
    prev: Option<OsString>,
}

impl EnvVarGuard {
    pub(super) fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
        let prev = std::env::var_os(key);
        crate::env::set_var(key, value);
        Self { key, prev }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        if let Some(prev) = &self.prev {
            crate::env::set_var(self.key, prev);
        } else {
            crate::env::remove_var(self.key);
        }
    }
}

#[path = "cases.rs"]
pub(super) mod cases;

#[path = "durability.rs"]
mod durability;

#[path = "final_cache_skip.rs"]
mod final_cache_skip;

#[path = "compaction_boundary.rs"]
mod compaction_boundary;

#[path = "resume_once.rs"]
mod resume_once;

#[test]
fn rename_and_bookmark_strip_ansi_escapes_and_control_chars() {
    let mut s = Session::create(None, None);
    s.rename_title(Some("줄바꿈\n제어\x1b[31m문자\x1b]52;c;ZXZpbA==\x07".to_string()));
    assert_eq!(s.display_title(), Some("줄바꿈 제어문자"));

    s.mark_saved(Some("\x1b[1m북마크\t라벨\r\n".to_string()));
    assert_eq!(s.display_title(), Some("북마크 라벨"));

    // Escape-only / control-only input becomes None rather than storing raw escapes.
    assert_eq!(sanitize_session_title("\x1b[31m\n\t\x1b]0;spoof\x07"), None);
}
