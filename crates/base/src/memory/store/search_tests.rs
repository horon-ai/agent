//! Tests for search: streams, fusion, filters, determinism and injection.

use super::tests_support::{TempRoot, fact};
use super::{MemoryWiki, SearchQuery};
fn store(label: &str) -> (TempRoot, MemoryWiki) {
    let root = TempRoot::new(label);
    let wiki = MemoryWiki::open(root.path()).expect("open the wiki");
    (root, wiki)
}

fn ids(wiki: &MemoryWiki, text: &str) -> Vec<String> {
    query(
        wiki,
        SearchQuery {
            text: text.to_string(),
            ..SearchQuery::default()
        },
    )
    .hits
    .into_iter()
    .map(|hit| hit.page.id)
    .collect()
}

fn query(wiki: &MemoryWiki, mut query: SearchQuery) -> super::SearchResults {
    query.limit.get_or_insert(10);
    wiki.search(&query).expect("search")
}

#[test]
fn query_syntax_is_never_injected_into_sqlite() {
    let (_root, mut wiki) = store("injection");
    wiki.write_page(&fact("mem_7001_j", "배포 창구", "배포는 화요일이다.", 1_700_000_000))
        .expect("write");
    for text in [
        "\" OR *",
        "NEAR(배포 회의, 3)",
        "배포 -회의",
        "(((",
        "배포\"; DROP TABLE pages; --",
        "*",
        "^배포$",
    ] {
        let results = wiki
            .search(&SearchQuery {
                text: text.to_string(),
                limit: Some(5),
                ..SearchQuery::default()
            })
            .unwrap_or_else(|error| panic!("query `{text}` must not fail: {error}"));
        // The table is still there: the next search still works.
        assert!(wiki.stats().expect("stats").pages == 1);
        drop(results);
    }
    assert_eq!(ids(&wiki, "배포"), vec!["mem_7001_j"]);
}
