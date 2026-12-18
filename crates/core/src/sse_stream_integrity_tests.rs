//! Regression coverage for #609: SSE stream data corruption.
use super::*;

#[test]
fn every_single_byte_split_point_round_trips() {
    // State-space sweep: splitting at any byte offset must reproduce the input.
    let text = "hello 读取 世界 mixed ascii";
    let bytes = text.as_bytes();
    for split in 0..=bytes.len() {
        let mut decoder = Utf8StreamDecoder::new();
        let mut out = decoder.decode(&bytes[..split]);
        out.push_str(&decoder.decode(&bytes[split..]));
        out.push_str(&decoder.flush());
        assert_eq!(out, text, "failed at split offset {split}");
    }
}
