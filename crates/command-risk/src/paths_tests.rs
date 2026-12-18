//! Path-layer tests.
//!
//! The catastrophic tier is the only protection that cannot be argued around,
//! so it gets adversarial coverage: every spelling of "the home directory" a
//! model might plausibly emit must resolve to the same verdict.

use super::*;

fn ctx() -> RiskContext {
    RiskContext {
        scratch_dir: Some(PathBuf::from("/home/u/.horon/scratch")),
        working_dir: Some(PathBuf::from("/home/u/proj")),
        home_dir: Some(PathBuf::from("/home/u")),
    }
}

#[test]
fn individual_credential_files_are_protected_not_just_their_directory() {
    // Exact-match alone left an obvious hole: deleting one private key is as
    // damaging as deleting ~/.ssh wholesale.
    let ctx = ctx();
    for path in [
        "/home/u/.ssh/id_ed25519",
        "/home/u/.ssh/config",
        "/home/u/.gnupg/secring.gpg",
        "/home/u/.aws/credentials",
        "/home/u/.kube/config",
    ] {
        assert!(
            is_catastrophic_target(Path::new(path), &ctx),
            "{path} must be protected"
        );
    }
}

#[test]
fn known_variables_do_not_bypass_protected_paths() {
    let ctx = ctx();
    for raw in [
        "$HOME",
        "${HOME}/.ssh/key",
        "$HORON_AGENT_SCRATCH_DIR/../..",
        "$HORON_AGENT_SCRATCH_DIR/../../../../etc/passwd",
    ] {
        let path = expand(raw, &ctx);
        assert_eq!(
            classify_target(&path, raw, true, &ctx).unwrap().level,
            RiskLevel::Catastrophic,
            "{raw}: {path:?}"
        );
    }
    let ctx = RiskContext {
        scratch_dir: Some(PathBuf::from("/etc")),
        ..ctx
    };
    let raw = "$HORON_AGENT_SCRATCH_DIR/passwd";
    assert_eq!(
        classify_target(&expand(raw, &ctx), raw, false, &ctx).unwrap().level,
        RiskLevel::Catastrophic
    );
}
