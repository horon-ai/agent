//! Tests for the backend: project keys, the store round trip, migration, and
//! concurrency.
//!
//! Every case drives the real `MemoryManager` against a private `HORON_HOME`, so
//! what is asserted is what a caller observes: which project a memory lands in,
//! what a second handle sees after a write, and what a migration leaves behind.

use super::*;
use crate::memory::memory_test_support::TempHome;
use crate::memory::migrate;
use crate::memory::{MemoryManager, MemoryScope, project_memory_file};
use crate::memory_graph::{EdgeKind, MemoryGraph};
use crate::memory_types::{MemoryCategory, MemoryEntry};
use horon_agent_time::{Duration, Timestamp};
use std::path::Path;

fn entry(category: MemoryCategory, content: &str, id: &str) -> MemoryEntry {
    MemoryEntry::new(category, content).with_id(id)
}

/// A realistic graph: every category, tags, every edge kind, reinforcements,
/// a superseded entry, an inactive entry, `goal:` and `skill:` ids, and Korean
/// and long bodies.
fn realistic_graph() -> MemoryGraph {
    let mut graph = MemoryGraph::new();
    let base = Timestamp::now() - Duration::days(30);

    let mut preference = entry(
        MemoryCategory::Preference,
        "민열님은 아침 회의를 오전 9시 이후로 잡는 것을 선호합니다.\n두 번째 줄도 함께 저장되어야 합니다.",
        "mem_1700000000000_1",
    );
    preference.tags = vec!["schedule".to_string(), "meeting".to_string(), "한글태그".to_string()];
    preference.access_count = 7;
    preference.strength = 3;
    preference.confidence = 0.75;
    preference.created_at = base;
    preference.updated_at = base + Duration::hours(2);
    preference.source = Some("conversation/2026-11-21".to_string());
    preference.trust = crate::memory_types::TrustLevel::High;
    preference.reinforcements = vec![crate::memory_types::Reinforcement {
        session_id: "session-alpha".to_string(),
        message_index: 12,
        timestamp: base + Duration::minutes(5),
    }];
    graph.add_memory(preference);

    let mut fact = entry(MemoryCategory::Fact, &"long body ".repeat(400), "mem_1700000000001_2");
    fact.tags = vec!["build".to_string()];
    fact.created_at = base;
    fact.updated_at = base;
    graph.add_memory(fact);

    let mut superseded = entry(
        MemoryCategory::Fact,
        "예전 배포 절차는 태그를 손으로 찍었습니다",
        "mem_1700000000002_3",
    );
    superseded.active = false;
    superseded.superseded_by = Some("mem_1700000000003_4".to_string());
    graph.add_memory(superseded);

    let mut survivor = entry(
        MemoryCategory::Correction,
        "배포 태그는 CI가 찍습니다",
        "mem_1700000000003_4",
    );
    survivor.tags = vec!["release".to_string()];
    graph.add_memory(survivor);

    let mut goal = entry(
        MemoryCategory::Custom("goal".to_string()),
        "Goal: Ship the hosting bundle\nStatus: active",
        "goal:6f9619ff-8b86-d011-b42d-00cf4fc964ff",
    );
    goal.tags = vec!["goal".to_string()];
    graph.add_memory(goal);

    let skill = entry(
        MemoryCategory::Custom("skills".to_string()),
        "Use the deploy checklist skill before every release.",
        "skill:deploy checklist",
    );
    graph.add_memory(skill);

    let entity = entry(
        MemoryCategory::Entity,
        "SURI builds the memory wiki",
        "mem_1700000000005_6",
    );
    graph.add_memory(entity);

    let lesson = entry(
        MemoryCategory::Lesson,
        "Rerun a failed job once before investigating",
        "mem_1700000000006_7",
    );
    graph.add_memory(lesson);

    graph.add_edge(
        "mem_1700000000000_1",
        "mem_1700000000003_4",
        EdgeKind::RelatesTo { weight: 0.8 },
    );
    graph.add_edge("mem_1700000000003_4", "mem_1700000000001_2", EdgeKind::Supersedes);
    graph.add_edge("mem_1700000000003_4", "mem_1700000000000_1", EdgeKind::Contradicts);
    graph.add_edge("mem_1700000000006_7", "mem_1700000000001_2", EdgeKind::DerivedFrom);
    graph
}

/// Every non-derived field of every entry, as a comparable string.
fn entry_fingerprint(entry: &MemoryEntry) -> String {
    format!(
        "{}|{:?}|{}|{:?}|{}|{}|{}|{:?}|{:?}|{}|{}|{}|{:?}|{:?}|{:?}|{}",
        entry.id,
        entry.category,
        entry.content,
        entry.tags,
        entry.created_at,
        entry.updated_at,
        entry.access_count,
        entry.source,
        entry.trust,
        entry.strength,
        entry.active,
        entry.superseded_by.as_deref().unwrap_or(""),
        entry.reinforcements,
        entry.embedding.is_some(),
        entry.embedding_model,
        entry.confidence,
    )
}

/// Every memory-to-memory edge, sorted, as a comparable string.
fn edge_fingerprints(graph: &MemoryGraph) -> Vec<String> {
    let mut edges = Vec::new();
    for (from, list) in &graph.edges {
        for edge in list {
            if edge.target.starts_with("tag:") || edge.target.starts_with("cluster:") {
                continue;
            }
            edges.push(format!("{from} -> {} {:?}", edge.target, edge.kind));
        }
    }
    edges.sort();
    edges
}

#[test]
fn a_migrated_graph_round_trips_every_field_and_edge() {
    TempHome::with(|home| {
        let manager = MemoryManager::new().with_project_dir(home.path().join("project"));
        let expected = realistic_graph();
        manager.save_project_graph(&expected).expect("save the realistic graph");

        let loaded = manager.load_project_graph().expect("reload the project graph");

        assert_eq!(
            loaded.memories.len(),
            expected.memories.len(),
            "every memory must survive the round trip"
        );
        let mut ids: Vec<&String> = expected.memories.keys().collect();
        ids.sort();
        for id in ids {
            let before = expected.get_memory(id).expect("source entry");
            let after = loaded.get_memory(id).expect("stored entry");
            assert_eq!(
                entry_fingerprint(before),
                entry_fingerprint(after),
                "entry {id} changed"
            );
        }
        assert_eq!(
            edge_fingerprints(&loaded),
            edge_fingerprints(&expected),
            "edges changed"
        );

        // The embedding is derived data and is deliberately not stored.
        assert!(loaded.memories.values().all(|entry| entry.embedding.is_none()));

        // Tags survive as their own nodes and stay searchable.
        assert_eq!(loaded.get_memories_by_tag("schedule").len(), 1);
        assert_eq!(loaded.get_memories_by_tag("한글태그").len(), 1);
        assert!(
            loaded
                .memories
                .contains_key("goal:6f9619ff-8b86-d011-b42d-00cf4fc964ff")
        );
        assert!(loaded.memories.contains_key("skill:deploy checklist"));
    });
}

#[test]
fn project_memories_are_separated_per_directory_and_never_shared() {
    TempHome::with(|home| {
        let first = home.path().join("a").join("x");
        let second = home.path().join("b").join("x");
        std::fs::create_dir_all(&first).expect("create first");
        std::fs::create_dir_all(&second).expect("create second");

        MemoryManager::new()
            .with_project_dir(&first)
            .remember_project(MemoryEntry::new(MemoryCategory::Fact, "first project note"))
            .expect("remember in the first project");
        MemoryManager::new()
            .with_project_dir(&second)
            .remember_project(MemoryEntry::new(MemoryCategory::Fact, "second project note"))
            .expect("remember in the second project");

        let first_memories: Vec<String> = MemoryManager::new()
            .with_project_dir(&first)
            .load_project_graph()
            .expect("read the first project")
            .all_memories()
            .map(|entry| entry.content.clone())
            .collect();
        let second_memories: Vec<String> = MemoryManager::new()
            .with_project_dir(&second)
            .load_project_graph()
            .expect("read the second project")
            .all_memories()
            .map(|entry| entry.content.clone())
            .collect();
        assert_eq!(first_memories, vec!["first project note".to_string()]);
        assert_eq!(second_memories, vec!["second project note".to_string()]);

        // The same directory through a symlink is the same project, not a third.
        let link = home.path().join("x-link");
        make_symlink(&first, &link);
        let through_link: Vec<String> = MemoryManager::new()
            .with_project_dir(&link)
            .load_project_graph()
            .expect("read through the link")
            .all_memories()
            .map(|entry| entry.content.clone())
            .collect();
        assert_eq!(through_link, vec!["first project note".to_string()]);
    });
}

#[test]
fn concurrent_writers_from_two_handles_lose_nothing() {
    TempHome::with(|home| {
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).expect("create project");
        let handles: Vec<_> = (0..2)
            .map(|_| MemoryManager::new().with_project_dir(&project))
            .collect();

        std::thread::scope(|scope| {
            for (index, manager) in handles.iter().enumerate() {
                scope.spawn(move || {
                    for step in 0..5 {
                        manager
                            .remember_project(MemoryEntry::new(
                                MemoryCategory::Fact,
                                format!("writer {index} step {step}"),
                            ))
                            .expect("remember under contention");
                    }
                });
            }
        });

        let contents: Vec<String> = MemoryManager::new()
            .with_project_dir(&project)
            .list_all_scoped(MemoryScope::Project)
            .expect("list everything")
            .into_iter()
            .map(|entry| entry.content)
            .collect();
        assert_eq!(contents.len(), 10, "every write must survive: {contents:?}");
    });
}

#[test]
fn migrate_imports_a_pre_wiki_file_and_preserves_the_original() {
    TempHome::with(|home| {
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).expect("create project");
        let source_file = project_memory_file(&project).expect("pre-wiki path");
        std::fs::create_dir_all(source_file.parent().expect("pre-wiki parent")).expect("create the source directory");
        let expected = realistic_graph();
        std::fs::write(&source_file, serde_json::to_vec(&expected).expect("serialize")).expect("write the JSON source");
        let original = std::fs::read(&source_file).expect("read the JSON source back");

        let manager = MemoryManager::new().with_project_dir(&project);
        let loaded = manager.load_project_graph().expect("load after migration");
        assert_eq!(loaded.memories.len(), expected.memories.len());

        assert_eq!(
            std::fs::read(&source_file).expect("the original is still readable"),
            original,
            "migration must never rewrite its source"
        );

        // Every non-derived field survived.
        for id in expected.memories.keys() {
            assert_eq!(
                entry_fingerprint(expected.get_memory(id).expect("source")),
                entry_fingerprint(loaded.get_memory(id).expect("migrated")),
                "entry {id} changed in migration"
            );
        }
        assert_eq!(edge_fingerprints(&loaded), edge_fingerprints(&expected));

        // A migration record names the source and its hash.
        let record = std::fs::read_to_string(home.path().join("memory").join("migration.json"))
            .expect("the migration record exists");
        assert!(record.contains("sha256"), "{record}");
        let log: serde_json::Value = serde_json::from_str(&record).expect("the record is JSON");
        let source = log["sources"]
            .as_object()
            .and_then(|sources| sources.values().next())
            .expect("one source record");
        assert_eq!(source["entries"], 8, "the record carries the entry count: {record}");
        assert_eq!(source["edges"], 11, "the record carries the edge count: {record}");
        assert_eq!(source["imported"], 8, "the record carries what was imported: {record}");
    });
}

#[test]
fn a_failed_page_write_leaves_the_source_and_the_store_recoverable() {
    TempHome::with(|home| {
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).expect("create project");
        let source_file = project_memory_file(&project).expect("pre-wiki path");
        std::fs::create_dir_all(source_file.parent().expect("pre-wiki parent")).expect("create the source directory");
        std::fs::write(&source_file, serde_json::to_vec(&realistic_graph()).expect("serialize"))
            .expect("write the JSON source");
        let original = std::fs::read(&source_file).expect("read back");

        // Fail the third page write, as a full disk or a permission error would.
        let store = Store::open(false, Some(&project)).expect("store");
        let (lock, mut wiki) = store.migration_session().expect("session");
        let mut written = 0usize;
        let report = migrate::import_file_with(
            &mut wiki,
            store.root(),
            &source_file,
            Some(store.project_key().expect("project key")),
            &mut |pages_written| {
                if pages_written == 3 {
                    anyhow::bail!("injected failure after three pages")
                }
                written += 1;
                Ok(())
            },
        );
        assert!(report.is_err(), "the injected failure must surface");
        assert!(written >= 3);
        // Release the session lock so the recovery read below can take it.
        drop(wiki);
        drop(lock);

        assert_eq!(
            std::fs::read(&source_file).expect("original still there"),
            original,
            "a failed migration must not touch its source"
        );

        // The store is consistent: what was written reads back, and the next
        // run completes without duplicating a page.
        let manager = MemoryManager::new().with_project_dir(&project);
        let first = manager.load_project_graph().expect("recover after the failure");
        assert_eq!(first.memories.len(), realistic_graph().memories.len());
        let second = manager.load_project_graph().expect("a second read");
        assert_eq!(first.memories.len(), second.memories.len(), "no duplicate pages");
    });
}

#[test]
fn migrate_excludes_duplicate_test_global_and_fails_cleanly_when_fenced() {
    let temp = TempHome::enter();
    let home = temp.path();
    let mem_root = home.join("memory");
    std::fs::create_dir_all(mem_root.join("test")).expect("create test dir");

    let mut global = MemoryGraph::new();
    global.add_memory(MemoryEntry::new(
        MemoryCategory::Fact,
        "배포 전 스테이징 점검".to_string(),
    ));
    crate::storage::write_json(&mem_root.join("global.json"), &global).expect("write global.json");

    let mut test_global = MemoryGraph::new();
    test_global.add_memory(MemoryEntry::new(MemoryCategory::Fact, "테스트 글로벌 항목".to_string()));
    crate::storage::write_json(&mem_root.join("test/test_global.json"), &test_global).expect("write test_global.json");

    let store = Store::open(false, None).expect("open store");
    let dry = migrate::migrate_all(&store, true).expect("dry run");
    assert_eq!(dry.files, 2, "test_global.json must be counted once, not twice");
    assert_eq!(dry.imported, 2);

    // Fence the volume before migrating: migrate must fail without writing
    // migration.json so lifting the fence later imports every entry.
    let layout = crate::memory::export::VolumeLayout::for_home(home.to_path_buf());
    crate::memory::export::fence::fence_without_store(&layout).expect("fence volume");
    let fenced_err = migrate::migrate_all(&store, false).expect_err("fenced migrate must fail");
    assert!(fenced_err.to_string().contains("quiesced"), "{fenced_err}");
    assert!(
        !mem_root.join("migration.json").exists(),
        "fenced migrate must not poison migration.json"
    );

    crate::memory::export::fence::resume(&layout).expect("resume fence");
    let report = migrate::migrate_all(&store, false).expect("migrate after resume");
    assert_eq!(report.files, 2);
    assert_eq!(report.imported, 2);
    assert_eq!(report.unchanged, 0);
    assert!(report.refused.is_empty(), "{:?}", report.refused);
}

#[test]
fn mid_file_write_fence_aborts_migration_without_refusals_or_poisoning_log() {
    let temp = TempHome::enter();
    let home = temp.path();
    let mem_root = home.join("memory");
    std::fs::create_dir_all(&mem_root).expect("create memory dir");

    let mut graph = MemoryGraph::new();
    for label in ["첫 번째 사실", "두 번째 사실", "세 번째 사실"] {
        graph.add_memory(MemoryEntry::new(MemoryCategory::Fact, label.to_string()));
    }
    let source = mem_root.join("global.json");
    crate::storage::write_json(&source, &graph).expect("write global.json");

    let layout = crate::memory::export::VolumeLayout::for_home(home.to_path_buf());
    let store = Store::open(false, None).expect("open store");
    let (lock, mut wiki) = store.migration_session().expect("migration session");
    let fenced_err = migrate::import_file_with(&mut wiki, store.root(), &source, None, &mut |written| {
        if written == 1 {
            crate::memory::export::fence::fence_without_store(&layout)?;
        }
        Ok(())
    })
    .expect_err("a write fence appearing mid-file must abort migration instead of marking entries refused");
    assert!(fenced_err.to_string().contains("quiesced"), "{fenced_err}");
    assert!(
        !mem_root.join("migration.json").exists(),
        "aborted mid-file migration must not write migration.json"
    );
    drop(wiki);
    drop(lock);

    // Lifting the fence lets a follow-up migration finish the remaining 2 pages
    // without duplicating the page already written before the fence.
    crate::memory::export::fence::resume(&layout).expect("resume fence");
    let recovered = migrate::migrate_all(&store, false).expect("migrate remaining pages after resume");
    assert_eq!(recovered.files, 1);
    assert_eq!(recovered.imported, 2);
    assert_eq!(recovered.skipped, 1);
    assert!(recovered.refused.is_empty(), "{:?}", recovered.refused);

    let repeat = migrate::migrate_all(&store, false).expect("idempotent repeat");
    assert_eq!(repeat.unchanged, 1);
    assert_eq!(repeat.imported, 0);
}

/// Create a symlink to `target` at `link`.
///
/// The memory frontmatter is only exercised on the Unix targets the CI matrix
/// builds for; `platform-api`'s own symlink helper carries the Windows branch.
fn make_symlink(target: &Path, link: &Path) {
    if let Err(error) = horon_agent_platform::fs::symlink_file(target, link) {
        panic!("cannot create the symlink {}: {error}", link.display());
    }
}
