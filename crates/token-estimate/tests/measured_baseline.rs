use horon_agent_token_estimate::{TokenFamily, estimate_tokens_for_family};

const TOLERANCE: f64 = 0.15;

const JSON_SAMPLE: &str =
    r#"{"schema":"pi.review.v1","findings":[{"file":"src/main.rs","line":42,"severity":"P1"}],"verdict":"BLOCK"}"#;

fn assert_within_15_percent(sample: &str, estimate: usize, measured: u32) {
    let low = measured as f64 * (1.0 - TOLERANCE);
    let high = measured as f64 * (1.0 + TOLERANCE);
    assert!(
        (estimate as f64) >= low && (estimate as f64) <= high,
        "{sample}: estimate {estimate}, measured {measured}"
    );
}

#[test]
fn json_sample_within_15_percent() {
    assert_eq!(JSON_SAMPLE.chars().count(), 105);
    assert_within_15_percent(
        "json_sample",
        estimate_tokens_for_family(JSON_SAMPLE, TokenFamily::O200k),
        33,
    );
    assert_within_15_percent(
        "json_sample cl100k",
        estimate_tokens_for_family(JSON_SAMPLE, TokenFamily::Cl100k),
        32,
    );
}
