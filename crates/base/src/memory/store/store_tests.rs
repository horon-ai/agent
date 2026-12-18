//! Tests for the store: CRUD, versions, rebuild, corruption, delete semantics,
//! isolation and concurrent writers.

use super::tests_support::{TempRoot, at, fact, preference};
use super::{MemoryWiki, SearchQuery, document};
use horon_agent_memory_types::page::PageId;

fn open(root: &TempRoot) -> MemoryWiki {
    MemoryWiki::open(root.path()).expect("open the wiki")
}

fn id(raw: &str) -> PageId {
    PageId::parse(raw).expect("valid id")
}

fn search_ids(wiki: &MemoryWiki, text: &str) -> Vec<String> {
    wiki.search(&SearchQuery {
        text: text.to_string(),
        limit: Some(10),
        ..SearchQuery::default()
    })
    .expect("search")
    .hits
    .into_iter()
    .map(|hit| hit.page.id)
    .collect()
}

#[test]
fn create_read_update_and_delete_a_page() {
    let root = TempRoot::new("crud");
    let mut wiki = open(&root);
    let mut page = preference(
        "mem_1001_a",
        "아침 회의 선호",
        "아침 9시 이전 회의를 선호한다.",
        1_700_000_000,
    );
    page.tags = vec!["schedule".to_string()];
    let outcome = wiki.write_page(&page).expect("write");
    assert_eq!(outcome.path, "preferences/mem_1001_a.md");
    assert_eq!(outcome.revision, 1);

    let file = root.path().join("wiki").join("preferences").join("mem_1001_a.md");
    let text = std::fs::read_to_string(&file).expect("page file");
    assert_eq!(text, document::encode(&page).expect("encode"));
    assert!(file.starts_with(root.path().join("wiki")), "inside the wiki root");

    let read_back = wiki.page(&id("mem_1001_a")).expect("page").expect("present");
    assert_eq!(read_back, page);
    assert_eq!(search_ids(&wiki, "아침 회의"), vec!["mem_1001_a"]);

    let mut updated = page.clone();
    updated.body = "아침 10시 회의도 괜찮다.".to_string();
    updated.updated_at = at(1_700_000_500);
    let outcome = wiki.write_page(&updated).expect("update");
    assert_eq!(outcome.revision, 2);
    assert_eq!(
        wiki.page(&id("mem_1001_a")).expect("page").expect("present").body,
        updated.body
    );
    let versions = wiki.versions(&id("mem_1001_a")).expect("versions");
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].rev, 1);
    assert_eq!(versions[0].body, "아침 9시 이전 회의를 선호한다.");
    assert_eq!(versions[1].rev, 2);
    assert_eq!(versions[1].body, updated.body);

    let deleted = wiki.delete_page(&id("mem_1001_a")).expect("delete");
    assert!(deleted.file_removed);
    assert!(deleted.rows_removed);
    assert!(!file.exists(), "the markdown file is gone");
    assert!(wiki.page(&id("mem_1001_a")).expect("page").is_none());
    assert!(wiki.versions(&id("mem_1001_a")).expect("versions").is_empty());
    assert!(wiki.list(&super::ListFilter::default()).expect("list").is_empty());
    assert!(search_ids(&wiki, "아침 회의").is_empty());
    assert_eq!(wiki.stats().expect("stats").pages, 0);
}

#[test]
fn a_corrupt_index_is_rebuilt_from_the_files() {
    let root = TempRoot::new("corrupt");
    let mut wiki = open(&root);
    wiki.write_page(&fact("mem_1401_i", "배포", "배포는 화요일이다.", 1_700_000_000))
        .expect("write");
    drop(wiki);
    std::fs::write(root.path().join("index.sqlite"), b"this is not a database").expect("corrupt the index");
    let wiki = open(&root);
    assert_eq!(search_ids(&wiki, "배포"), vec!["mem_1401_i"]);
    assert_eq!(wiki.stats().expect("stats").pages, 1);
}

#[cfg(unix)]
#[test]
fn a_symlinked_page_file_is_never_indexed_or_read() {
    let root = TempRoot::new("symlink");
    let outside = TempRoot::new("symlink-outside");
    let mut wiki = open(&root);
    wiki.write_page(&fact("mem_1701_m", "배포", "배포는 화요일이다.", 1_700_000_000))
        .expect("write");
    drop(wiki);

    let target = outside.path().join("outside.md");
    std::fs::write(
        &target,
        "---\nid: \"mem_9999_z\"\ntitle: \"바깥 페이지\"\nkind: \"fact\"\n---\n바깥 본문\n",
    )
    .expect("write the outside page");
    let link = root.path().join("wiki").join("facts").join("mem_9999_z.md");
    std::os::unix::fs::symlink(&target, &link).expect("symlink");

    let wiki = open(&root);
    assert_eq!(wiki.stats().expect("stats").pages, 1, "the symlink is not a page");
    assert!(wiki.page(&id("mem_9999_z")).expect("page").is_none());
    assert!(link.exists(), "the symlink itself is left alone");
    let outside_text = std::fs::read_to_string(&target).expect("outside file");
    assert!(outside_text.contains("바깥 본문"), "the target is untouched");
}
