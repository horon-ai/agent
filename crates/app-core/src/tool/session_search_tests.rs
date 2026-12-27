use super::*;
#[test]
fn date_filters_keep_the_forms_the_old_parser_accepted() {
    let read = |text: &str| parse_datetime_filter(Some(text), "after").expect("a readable filter");
    let fields = |text: &str| {
        let at = read(text).expect("a parsed filter");
        let c = at.calendar_utc();
        (c.year, c.month, c.day, c.hour, c.minute, c.second)
    };
    // Padded and unpadded days, leading and inner spaces, all read as the same
    // midnight the previous `%Y-%m-%d` reader produced.
    for text in ["2024-01-02", "2024-1-2", "  2024-1-2", "2024- 1- 2", "2024-01-02 "] {
        assert_eq!(fields(text), (2024, 1, 2, 0, 0, 0), "{text}");
    }
    // A signed year is how the extended form was spelled.
    assert_eq!(fields("-0044-03-15"), (-44, 3, 15, 0, 0, 0));
    // A full timestamp still goes through the strict RFC 3339 grammar first.
    assert_eq!(fields("2024-01-02T03:04:05Z"), (2024, 1, 2, 3, 4, 5));
    assert_eq!(fields("2024-01-02T03:04:05+09:00"), (2024, 1, 1, 18, 4, 5));
}

#[test]
fn a_date_filter_refuses_what_was_never_read() {
    for text in [
        // No such day.
        "2024-02-30",
        // The filter trims surrounding whitespace, but trailing text is invalid.
        "2024-01-02extra",
        // A zone keyword and a colon-less offset belong to no accepted form.
        "2024-01-02T03:04:05UTC",
        "2024-01-02T03:04:05+0900",
        "tomorrow",
    ] {
        assert!(
            parse_datetime_filter(Some(text), "after").is_err(),
            "{text} must be refused"
        );
    }
}

#[tokio::test]
async fn validation_refusals_set_failed_verdict_and_reject_unknown_fields() {
    let tool = SessionSearchTool::new();
    let ctx = ToolContext {
        session_id: "s-validate".to_string(),
        message_id: "m".to_string(),
        tool_call_id: "c".to_string(),
        working_dir: None,
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: super::super::ToolExecutionMode::Direct,
    };

    for invalid in [
        json!({"query": ""}),
        json!({"query": "database", "role": "bogus"}),
        json!({"query": "database", "after": "not-a-date"}),
        json!({"query": "database", "limit": 9999}),
    ] {
        let out = tool
            .execute(invalid.clone(), ctx.clone())
            .await
            .expect("validation refusal returns structured output");
        assert_eq!(
            out.verdict,
            Some(horon_agent_tool_types::ToolVerdict::Failed),
            "expected Failed verdict for {invalid}, got {out:?}"
        );
    }

    let err = tool
        .execute(json!({"query": "database", "from": "2026-01-01"}), ctx)
        .await
        .expect_err("unknown field must fail deserialization");
    assert!(err.to_string().contains("unknown field"), "{err}");
}

#[test]
fn cjk_and_hangul_bigrams_match_particles_and_compounds() {
    let dir = tempfile::tempdir().expect("tempdir");
    let index_path = dir.path().join("idx.bin");
    let docs = [
        "데이터베이스에서 발생한 치명적 오류를 수정했습니다. 쿠버네티스배포파이프라인 점검 완료.",
        "設定ファイルから認証情報を読み込みました。",
        "unrelated english architecture notes only",
    ];
    let specs: Vec<IndexFileSpec> = (0..docs.len())
        .map(|i| IndexFileSpec {
            key: format!("s{i}"),
            mtime_ms: 1000,
            size: docs[i].len() as u64,
        })
        .collect();
    let index = session_search_index::build_or_update(&index_path, &specs, &|slot| Some(docs[slot].to_string()))
        .expect("build index");

    assert_eq!(index.candidate_slots(&["데이터베이스".to_string()], 1), vec![0]);
    assert_eq!(index.candidate_slots(&["배포파이프라인".to_string()], 1), vec![0]);
    assert_eq!(index.candidate_slots(&["오류".to_string()], 1), vec![0]);
    assert_eq!(index.candidate_slots(&["設定".to_string()], 1), vec![1]);
    assert!(index.candidate_slots(&["결제시스템".to_string()], 1).is_empty());
}

#[test]
fn external_jsonl_with_invalid_utf8_line_keeps_korean_messages_before_and_after() {
    let dir = tempfile::tempdir().expect("tempdir");

    let claude_path = dir.path().join("claude-corrupt.jsonl");
    let mut claude_bytes = Vec::new();
    claude_bytes.extend_from_slice(
        r#"{"type":"user","uuid":"u1","sessionId":"c1","message":{"role":"user","content":"쿠버네티스 배포파이프라인 점검"}}"#
            .as_bytes(),
    );
    claude_bytes.push(b'\n');
    claude_bytes.extend_from_slice(b"\xff\xfe bad utf8 line\n");
    claude_bytes.extend_from_slice(
        r#"{"type":"assistant","uuid":"a1","sessionId":"c1","message":{"role":"assistant","content":[{"type":"text","text":"비정상라인뒤한글복구"}]}}"#
            .as_bytes(),
    );
    claude_bytes.push(b'\n');
    std::fs::write(&claude_path, &claude_bytes).expect("write claude jsonl");

    let query = QueryProfile::new("비정상라인뒤한글복구");
    assert!(
        raw_matches_query(&claude_bytes, &query),
        "raw pre-filter must still match Korean text when file has an invalid UTF-8 byte"
    );
    let claude_msgs = load_claude_external_messages(&claude_path, false);
    assert_eq!(claude_msgs.len(), 2, "expected messages before and after corrupt line");
    assert!(claude_msgs[0].text.contains("배포파이프라인"));
    assert!(claude_msgs[1].text.contains("비정상라인뒤한글복구"));

    let codex_path = dir.path().join("codex-corrupt.jsonl");
    let mut codex_bytes = Vec::new();
    codex_bytes.extend_from_slice(br#"{"type":"session_meta","payload":{"id":"codex-1","cwd":"/tmp"}}"#);
    codex_bytes.push(b'\n');
    codex_bytes.extend_from_slice(b"\xff\xfe invalid utf8\n");
    codex_bytes.extend_from_slice(
        r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"코덱스복구확인"}]}}"#
            .as_bytes(),
    );
    codex_bytes.push(b'\n');
    std::fs::write(&codex_path, &codex_bytes).expect("write codex jsonl");

    let codex_rec = load_codex_external_session(&codex_path, false)
        .expect("load codex")
        .expect("codex record");
    assert_eq!(codex_rec.messages.len(), 1);
    assert!(codex_rec.messages[0].text.contains("코덱스복구확인"));
}
