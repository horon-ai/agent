use super::*;
use serde_json::json;

fn message(id: &str, input: u64, output: u64) -> Value {
    json!({"kind": "message_appended", "event_id": id, "payload": {"message": {
        "token_usage": {"input_tokens": input, "output_tokens": output},
    }}})
}

fn model(name: &str) -> Value {
    json!({"kind": "metadata_changed", "payload": {"metadata": {"model": name}}})
}

fn stored(events: &[Value]) -> Reading {
    let path = std::env::temp_dir().join(format!("horon-usage-split-{}.jsonl", std::process::id()));
    let lines: Vec<String> = events.iter().map(Value::to_string).collect();
    std::fs::write(&path, lines.join("\n")).unwrap();
    let reading = read_canonical(&path, None);
    std::fs::remove_file(&path).unwrap();
    reading
}

fn split(by_model: &ModelSums) -> Vec<(Option<&str>, Option<u64>, u64)> {
    by_model
        .iter()
        .map(|(model, sums)| (model.as_deref(), sums.input, sums.requests))
        .collect()
}

#[test]
fn a_request_counts_for_the_model_that_served_it() {
    let events = [model("a"), message("1", 10, 1), model("b"), message("2", 200, 2)];
    let stored_only = resolve("s", stored(&events), None, &Cache::default());
    assert_eq!(stored_only.1.as_deref(), Some("b"));
    assert_eq!(
        split(&stored_only.2),
        [(Some("a"), Some(10), 1), (Some("b"), Some(200), 1)]
    );

    // The daemon already counts a third request that is not stored yet.
    let mut cache = Cache::default();
    cache.note_state(
        "s",
        &json!({"provider_model": "b", "token_usage_totals": {
            "input_tokens": 1210, "output_tokens": 6, "messages_with_token_usage": 3,
        }}),
    );
    let live = resolve("s", stored(&events), Some("s"), &cache);
    assert_eq!(live.0.input, Some(1210));
    assert_eq!(split(&live.2), [(Some("a"), Some(10), 1), (Some("b"), Some(1200), 2)]);
}

#[test]
fn a_request_outside_every_conversation_is_counted() {
    let home = std::env::temp_dir().join(format!("horon-side-usage-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let line = |at: &str, input: u64| {
        json!({"at": at, "provider": "p", "model": "m", "input_tokens": input, "output_tokens": 5,
            "cache_read_input_tokens": null, "cache_creation_input_tokens": null})
        .to_string()
    };
    let lines = [
        line("2026-12-01T10:00:00Z", 100),
        line("2026-12-02T00:00:00Z", 30),
        line("2026-12-02T23:59:59Z", 12),
        line("2026-12-02T23:59:59Z", 7)[..40].to_string(),
    ];
    std::fs::write(horon_agent_base::side_usage::path(&home), lines.join("\n")).unwrap();
    let report = local::local_usage(&home, Some("2026-12-02"), None).unwrap();
    std::fs::remove_dir_all(&home).unwrap();
    assert_eq!(
        serde_json::to_value(&report.rows).unwrap(),
        json!([{"date": "2026-12-02", "provider": "p", "model": "m", "input": 42, "output": 10,
            "cache_read_input": null, "cache_creation_input": null, "requests": 2}])
    );
}
