//! Tests for the shared page model.

use crate::page::{MemoryPage, PAGE_ID_MAX_BYTES, PageId, PageIdError, PageKind, validate_project_slug};
use crate::{MemoryCategory, MemoryEntry, Reinforcement, TrustLevel};
use horon_agent_time::Timestamp;

fn ts(seconds: i64) -> Timestamp {
    Timestamp::from_timestamp_millis(seconds * 1_000).expect("in range")
}

#[test]
fn ids_that_would_escape_the_wiki_are_rejected() {
    assert_eq!(PageId::parse(""), Err(PageIdError::Empty));
    assert_eq!(PageId::parse("."), Err(PageIdError::LeadingDot));
    assert_eq!(PageId::parse(".."), Err(PageIdError::LeadingDot));
    assert_eq!(PageId::parse(".hidden"), Err(PageIdError::LeadingDot));
    assert_eq!(PageId::parse("../etc/passwd"), Err(PageIdError::LeadingDot));
    assert_eq!(PageId::parse("a/b"), Err(PageIdError::Separator));
    assert_eq!(PageId::parse("/abs"), Err(PageIdError::Separator));
    assert_eq!(PageId::parse("a\\b"), Err(PageIdError::Separator));
    assert_eq!(PageId::parse("a\0b"), Err(PageIdError::Control));
    assert_eq!(PageId::parse("a\nb"), Err(PageIdError::Control));
    assert_eq!(
        PageId::parse(&"x".repeat(PAGE_ID_MAX_BYTES + 1)),
        Err(PageIdError::TooLong {
            len: PAGE_ID_MAX_BYTES + 1
        })
    );
    assert_eq!(PageId::parse(&"A".repeat(200)), Err(PageIdError::TooLong { len: 200 }));
    assert_eq!(PageId::parse(&"가".repeat(50)), Err(PageIdError::TooLong { len: 150 }));
    let max_encoded = PageId::parse(&"A".repeat(PAGE_ID_MAX_BYTES)).expect("max encoded id fits NAME_MAX");
    assert!(
        max_encoded.file_name().len() <= 255,
        "encoded file name {} exceeds POSIX NAME_MAX",
        max_encoded.file_name().len()
    );
    assert_eq!(PageId::from_file_stem(&max_encoded.file_stem()), Ok(max_encoded));
}

#[test]
fn entry_round_trip_carries_every_non_derived_field() {
    let mut entry = MemoryEntry::new(MemoryCategory::Preference, "민열님은 아침 회의를 선호한다");
    entry.id = "goal:6f9619ff-8b86-d011-b42d-00c04fc964ff".to_string();
    entry.tags = vec!["schedule".to_string(), "meeting".to_string()];
    entry.refresh_search_text();
    entry.created_at = ts(1_700_000_000);
    entry.updated_at = ts(1_700_000_100);
    entry.access_count = 7;
    entry.source = Some("conversation/2026-11-21".to_string());
    entry.trust = TrustLevel::High;
    entry.strength = 9;
    entry.active = false;
    entry.superseded_by = Some("mem_2_b".to_string());
    entry.reinforcements = vec![Reinforcement {
        session_id: "session-1".to_string(),
        message_index: 3,
        timestamp: ts(1_700_000_050),
    }];
    entry.embedding = Some(vec![0.5, 0.25]);
    entry.embedding_model = Some("openai:text-embedding-3-small".to_string());
    entry.confidence = 0.42;

    let page = MemoryPage::from_entry(&entry, Some("horon-agent".to_string())).expect("page");
    assert_eq!(page.kind, PageKind::Preference);
    assert_eq!(page.title, "민열님은 아침 회의를 선호한다");
    assert_eq!(page.body, entry.content);
    assert_eq!(page.project, Some("horon-agent".to_string()));

    let back = page.to_entry();
    assert_eq!(back.id, entry.id);
    assert_eq!(back.category, entry.category);
    assert_eq!(back.content, entry.content);
    assert_eq!(back.tags, entry.tags);
    assert_eq!(back.created_at, entry.created_at);
    assert_eq!(back.updated_at, entry.updated_at);
    assert_eq!(back.access_count, 7);
    assert_eq!(back.source, entry.source);
    assert_eq!(back.trust, TrustLevel::High);
    assert_eq!(back.strength, 9);
    assert!(!back.active);
    assert_eq!(back.superseded_by, entry.superseded_by);
    assert_eq!(back.reinforcements.len(), 1);
    assert_eq!(back.reinforcements[0].session_id, "session-1");
    assert_eq!(back.reinforcements[0].message_index, 3);
    assert_eq!(back.confidence, 0.42);
    // Embeddings are derived and never stored in the wiki.
    assert!(back.embedding.is_none());
    assert!(back.embedding_model.is_none());
    assert_eq!(back.search_text, entry.search_text);
}

#[test]
fn project_slugs_are_one_safe_path_component() {
    for slug in ["horon-agent", "horon_agent", "a", "0abc", &"p".repeat(64)] {
        assert!(validate_project_slug(slug).is_ok(), "{slug} should be accepted");
    }
    for slug in [
        "",
        "Horon",
        "-lead",
        ".",
        "..",
        "a/b",
        "a\\b",
        "a b",
        "가",
        &"p".repeat(65),
    ] {
        assert!(validate_project_slug(slug).is_err(), "{slug} should be rejected");
    }
}
