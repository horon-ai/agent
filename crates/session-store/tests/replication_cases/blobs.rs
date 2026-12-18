use super::*;
use horon_agent_session_store::blob_exchange::*;

#[test]
fn symlink_staging_and_blob_destinations_never_escape_the_owned_session() {
    // Given an outside sentinel and a symlink planted at a transfer path.
    use std::os::unix::fs::symlink;
    let h = Home::new();
    seed(&h, &[root()]);
    let outside = h.0.join("sentinel");
    fs::write(&outside, b"untouched").unwrap();
    let chunk = SessionBlobChunk {
        sha256: sha256_hex(b"x"),
        offset: 0,
        data_base64: "eA==".into(),
        next_offset: 1,
        total_size: 1,
        complete: true,
    };
    let stage = h.paths().session_dir(&sid()).unwrap().join(".blob-staging");
    symlink(&h.0, &stage).unwrap();
    // When the staging path escapes, then the original destination escapes.
    assert_eq!(
        import_blob(&h.paths(), &sid(), &chunk).unwrap_err().code,
        StoreErrorCode::UnsafePath
    );
    fs::remove_file(&stage).unwrap();
    let blobs = h.paths().blobs_dir(&sid()).unwrap();
    fs::DirBuilder::new().mode(0o700).create(&blobs).unwrap();
    symlink(&outside, h.paths().blob_file(&sid(), &chunk.sha256).unwrap()).unwrap();
    assert!(import_blob(&h.paths(), &sid(), &chunk).is_err());
    // Then external data is unchanged.
    assert_eq!(fs::read(outside).unwrap(), b"untouched");
}
