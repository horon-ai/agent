//! The bearer credential store: issue, rotate, revoke and verification.
//!
//! Every assertion here is about the contract the bridge depends on: the file
//! holds only a digest, a credential is printed once, revoking stops it, and a
//! file that is not owner-only refuses instead of authenticating anybody.
use super::*;
use sha2::{Digest, Sha256};

/// A throwaway root with its own `harness-api/` directory.
struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after the epoch")
            .as_nanos()
            % 1_000_000_000;
        let root = std::env::temp_dir().join(format!("horon-api-cred-{name}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&root).expect("scratch root");
        Self { root }
    }

    fn store(&self) -> CredentialStore {
        CredentialStore::at(self.root.join(CREDENTIALS_DIRECTORY).join(CREDENTIALS_FILE))
    }

    fn credential_directory(&self) -> PathBuf {
        self.root.join(CREDENTIALS_DIRECTORY)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn read_store_text(store: &CredentialStore) -> String {
    std::fs::read_to_string(store.path()).expect("the store file exists after issue")
}

#[test]
fn issuing_returns_the_token_once_and_stores_only_its_digest() {
    let scratch = Scratch::new("issue");
    let store = scratch.store();
    let issued = store.issue(Some("laptop")).expect("issue");
    assert_eq!(issued.token.len(), 64);
    assert!(issued.token.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert!(issued.token.bytes().all(|byte| !byte.is_ascii_uppercase()));

    let text = read_store_text(&store);
    assert!(
        !text.contains(&issued.token),
        "the plaintext token must never reach the file"
    );
    assert!(text.contains("sha256:"), "{text}");
    assert!(text.contains(&format!(
        "sha256:{}",
        hex::encode(Sha256::digest(issued.token.as_bytes()))
    )));

    let records = store.records().expect("records");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id, issued.record.id);
    assert_eq!(records[0].label, "laptop");
    assert_eq!(records[0].rotated_at, None);

    // The same token is not available twice: a second issue makes a new one.
    let second = store.issue(Some("desktop")).expect("issue another");
    assert_ne!(second.token, issued.token);
    assert_eq!(store.records().expect("records").len(), 2);
}

#[test]
fn the_store_file_and_directory_are_owner_only() {
    let scratch = Scratch::new("modes");
    let store = scratch.store();
    store.issue(None).expect("issue");
    let file = std::fs::symlink_metadata(store.path()).expect("file metadata");
    let directory = std::fs::symlink_metadata(scratch.credential_directory()).expect("directory metadata");
    // `mode_bits` is `None` where the platform keeps access in an ACL instead of
    // a mode, so the assertion follows the platform rather than a cfg line.
    if let Some(bits) = horon_agent_platform::fs::mode_bits(&file) {
        assert_eq!(bits & 0o777, 0o600, "the credential file must be owner-only");
    }
    if let Some(bits) = horon_agent_platform::fs::mode_bits(&directory) {
        assert_eq!(bits & 0o777, 0o700, "the credential directory must be owner-only");
    }
}

#[test]
fn control_char_labels_and_selectors_escape_control_bytes_in_errors_while_keeping_korean() {
    let scratch = Scratch::new("ctrl");
    let store = scratch.store();

    let err = store
        .issue(Some("evil\x1b[31mred\x07\nnext"))
        .expect_err("control characters in label must be refused");
    let rendered = err.to_string();
    assert!(
        !rendered.chars().any(char::is_control),
        "error message leaked raw control bytes: {rendered:?}"
    );
    assert!(rendered.contains("contains a control character"), "{rendered}");

    let unknown = store
        .revoke("bad\x1b[32mselector")
        .expect_err("unknown selector must error");
    let rendered_unknown = unknown.to_string();
    assert!(
        !rendered_unknown.chars().any(char::is_control),
        "unknown-selector error leaked raw control bytes: {rendered_unknown:?}"
    );

    // Valid Korean labels issue cleanly even in tight consecutive writes.
    let first = store.issue(Some("한글-토큰-1")).expect("first korean issue");
    let second = store.issue(Some("한글-토큰-2")).expect("second korean issue");
    assert_eq!(first.record.label, "한글-토큰-1");
    assert_eq!(second.record.label, "한글-토큰-2");
    assert_eq!(store.records().expect("records").len(), 2);
}
