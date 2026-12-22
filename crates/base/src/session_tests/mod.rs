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
