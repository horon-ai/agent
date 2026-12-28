use super::*;
use std::ffi::OsString;

struct EnvRestore {
    key: &'static str,
    previous: Option<OsString>,
}

impl EnvRestore {
    fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
        let previous = std::env::var_os(key);
        crate::env::set_var(key, value);
        Self { key, previous }
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => crate::env::set_var(self.key, value),
            None => crate::env::remove_var(self.key),
        }
    }
}

#[test]
fn tenant_ids_that_could_leave_the_volume_root_are_refused_at_resolution() {
    for raw in ["..", "../bob", "alice/bob", "/alice", "Alice", ""] {
        let error = resolve(&HostingInputs {
            mode: Some("per-user-container".to_string()),
            tenant_id: Some(raw.to_string()),
            section: HostingSection::default(),
        })
        .expect_err(raw);
        assert!(
            matches!(error, HostingConfigError::InvalidTenantId { .. }),
            "{raw:?} gave {error:?}"
        );
    }
}

#[test]
fn hosting_inputs_ignore_fifo_config_without_blocking() {
    let _lock = crate::storage::lock_test_env();
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    if !std::process::Command::new("mkfifo")
        .arg(&config_path)
        .status()
        .is_ok_and(|status| status.success() && config_path.exists())
    {
        return;
    }

    let _home = EnvRestore::set("HORON_HOME", dir.path());
    let _mode = EnvRestore::set(HOSTING_MODE_ENV, "per-user-container");
    let _tenant = EnvRestore::set(TENANT_ID_ENV, "alice");

    let inputs = HostingInputs::from_environment();
    assert_eq!(inputs.mode.as_deref(), Some("per-user-container"));
    assert_eq!(inputs.tenant_id.as_deref(), Some("alice"));
    assert_eq!(inputs.section.mode, None);
    assert_eq!(inputs.section.allow_shared_children, None);
    assert_eq!(inputs.section.allowed_mcp_servers, None);
}
