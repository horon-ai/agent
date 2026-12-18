use super::*;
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
