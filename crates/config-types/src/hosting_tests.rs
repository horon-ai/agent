use super::*;

fn tenant(raw: &str) -> TenantId {
    TenantId::parse(raw).expect("valid tenant id")
}

#[test]
fn tenant_ids_that_could_escape_or_confuse_are_refused() {
    for raw in [
        "",
        ".",
        "..",
        "../alice",
        "alice/bob",
        "alice\\bob",
        "/alice",
        "-alice",
        "alice-",
        "Alice",
        "al ice",
        "alice.bob",
        "alicé",
        &"a".repeat(MAX_TENANT_ID_LEN + 1),
    ] {
        let error = TenantId::parse(raw).expect_err(raw);
        assert!(
            matches!(error, HostingConfigError::InvalidTenantId { .. }),
            "{raw:?} gave {error:?}"
        );
    }
    assert_eq!(
        TenantId::parse(&"a".repeat(MAX_TENANT_ID_LEN))
            .expect("max length is allowed")
            .as_str()
            .len(),
        MAX_TENANT_ID_LEN
    );
    assert_eq!(
        TenantId::parse("alice-01").expect("hyphen and digits").as_str(),
        "alice-01"
    );
}

#[test]
fn an_empty_server_list_refuses_every_server() {
    // `[]` in the file must keep its meaning: refuse all, not "no narrowing".
    let section: HostingSection = toml::from_str("allowed_mcp_servers = []\n").expect("an empty array parses");
    assert_eq!(section.allowed_mcp_servers, Some(Vec::new()));
    let policy = HostingPolicy::new(HostingMode::PerUserContainer, Some(tenant("alice")), &section).expect("policy");
    assert_eq!(policy.allowed_mcp_servers(), Some(&[][..]));
    assert!(!policy.permits_mcp_server("anything"));
}
