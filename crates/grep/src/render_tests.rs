use super::*;

fn grep_args(query: &str) -> GrepArgs {
    GrepArgs {
        query: query.to_string(),
        ..Default::default()
    }
}

#[test]
fn compact_match_line_bounds_huge_lines() {
    let line = format!(
        "{{\"output\":\"{}set_status_notice{}\"}}",
        "a".repeat(800),
        "b".repeat(800)
    );

    let compact = compact_rendered_match_line(&line, &grep_args("set_status_notice"));

    assert!(compact.contains("set_status_notice"));
    assert!(compact.contains("[truncated:"), "{compact}");
    assert!(
        compact.chars().count() < 340,
        "compact output should be bounded, got {} chars: {compact}",
        compact.chars().count()
    );
}

#[test]
fn compact_match_line_keeps_short_lines_verbatim() {
    let line = "fn set_status_notice() {}";
    assert_eq!(compact_rendered_match_line(line, &grep_args("set_status_notice")), line);
}

#[test]
fn compact_region_body_line_bounds_huge_lines() {
    let line = format!("function handleAuth(){{{}}}", "var x=1;".repeat(2000));

    let compact = compact_region_body_line(&line);

    assert!(compact.contains("[truncated:"), "{compact}");
    assert!(
        compact.chars().count() < 340,
        "compact region body line should be bounded, got {} chars",
        compact.chars().count()
    );

    let short = "fn small() {}";
    assert_eq!(compact_region_body_line(short), short);
}
