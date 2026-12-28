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

#[test]
fn matches_in_files_without_symbols_are_listed_without_group_lines() {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("notes.txt"), "one\n  needle two\n").expect("text file");
    std::fs::write(dir.path().join("code.rs"), "fn find() {\n    needle();\n}\n").expect("code file");
    let args = grep_args("needle");
    let result = crate::search::run_grep(dir.path(), &args).expect("search");

    let shown = render_grep_output(&result, &args, None);

    assert!(shown.contains("notes.txt\n  @ 2   needle two"), "{shown}");
    assert!(
        shown.contains("function find @ 1-3\n      - @ 2     needle();"),
        "{shown}"
    );
}
