use super::*;

fn inputs(bind: Option<&str>, section: HarnessApiConfig, credentials: bool) -> ExposureInputs {
    ExposureInputs {
        bind: bind.map(str::to_string),
        insecure_behind_proxy: None,
        section,
        credentials_available: credentials,
    }
}

#[test]
fn a_loopback_bind_without_a_credential_is_refused() {
    let error = resolve(&inputs(Some("[::1]:7946"), HarnessApiConfig::default(), false))
        .expect_err("loopback without a credential is refused");
    let text = error.to_string();
    assert!(text.contains("api-credentials issue"), "{text}");
    assert!(text.contains("every TCP connection authenticates"), "{text}");
}

#[test]
fn a_wildcard_ipv6_bind_is_non_loopback_and_needs_the_acknowledgement() {
    // Fly Machines and every dual-stack host bind `[::]` to accept both
    // families, so the wildcard must be classified as an exposed address
    // rather than slipping through as loopback.
    let error =
        resolve(&inputs(Some("[::]:7946"), HarnessApiConfig::default(), true)).expect_err("[::] is not loopback");
    assert!(error.to_string().contains("--api-insecure-behind-proxy"), "{error}");
    let acknowledged = ExposureInputs {
        bind: Some("[::]:7946".to_string()),
        insecure_behind_proxy: Some(true),
        section: HarnessApiConfig::default(),
        credentials_available: true,
    };
    let exposure = resolve(&acknowledged)
        .expect("an acknowledged wildcard resolves")
        .expect("exposure");
    assert!(!exposure.is_loopback());
    assert_eq!(exposure.bind().to_string(), "[::]:7946");
}
