//! Frame-reading limits: the bridge must not let one client's malformed or
//! unbounded input cost it memory or silence.

use super::*;

/// The cap is one exact number, and the structural gate reads it.
///
/// `MAX_FRAME_BYTES` is a wire contract, so the boundary is measured instead of
/// assumed: the largest frame the reader accepts is exactly the cap, and the
/// smallest it refuses is one byte above it. Both numbers go into one
/// `STRUCTURAL_PERF` line, which is what lets
/// `scripts/perf/check_structural.py` fail when the cap moves without a budget
/// edit.
#[tokio::test]
async fn the_frame_cap_is_exact_and_reported_to_the_structural_gate() {
    let cap = MAX_FRAME_BYTES as usize;
    let mut accepted = String::with_capacity(cap);
    accepted.push_str("{\"a\":1}");
    accepted.push_str(&"B".repeat(cap - accepted.len() - 1));
    accepted.push('\n');
    assert_eq!(accepted.len(), cap, "the accepted frame must sit exactly at the cap");
    let mut reader = BufReader::new(accepted.as_bytes());
    let mut line = String::new();
    assert_eq!(read_frame(&mut reader, &mut line).await.unwrap(), cap);
    assert_eq!(line.len(), cap);

    let mut rejected = String::with_capacity(cap + 1);
    rejected.push_str(&"B".repeat(cap));
    rejected.push('\n');
    assert_eq!(
        rejected.len(),
        cap + 1,
        "the refused frame must be one byte above the cap"
    );
    let mut reader = BufReader::new(rejected.as_bytes());
    let mut line = String::new();
    let error = read_frame(&mut reader, &mut line)
        .await
        .expect_err("one byte past the cap must be refused");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert!(error.to_string().contains("exceeds"), "error should say why: {error}");

    println!(
        "STRUCTURAL_PERF section=frame source=bridge max_frame_bytes={MAX_FRAME_BYTES} \
         accepted_frame_bytes={} rejected_frame_bytes={}",
        accepted.len(),
        rejected.len()
    );
}
