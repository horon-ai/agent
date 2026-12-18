use super::*;

use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

fn with_temp_home<F, T>(f: F) -> T
where
    F: FnOnce(&Path) -> T,
{
    let _guard = crate::storage::lock_test_env();
    let old = std::env::var("HORON_HOME").ok();
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time went backwards")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("horon-agent-test-{}", unique));
    fs::create_dir_all(&dir).expect("create temp dir");
    crate::env::set_var("HORON_HOME", &dir);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&dir)));

    match old {
        Some(value) => crate::env::set_var("HORON_HOME", value),
        None => crate::env::remove_var("HORON_HOME"),
    }
    let _ = fs::remove_dir_all(&dir);

    match result {
        Ok(value) => value,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

#[test]
fn manager_persists_and_forgets_memories() {
    with_temp_home(|_dir| {
        let manager = MemoryManager::new_test();
        let entry_project =
            MemoryEntry::new(MemoryCategory::Fact, "Project memory").with_embedding(vec![1.0, 0.0, 0.0]);
        let entry_global =
            MemoryEntry::new(MemoryCategory::Preference, "Global memory").with_embedding(vec![0.0, 1.0, 0.0]);

        let project_id = manager.remember_project(entry_project).expect("remember project");
        let global_id = manager.remember_global(entry_global).expect("remember global");

        let all = manager.list_all().expect("list all");
        assert_eq!(all.len(), 2);

        let search = manager.search("global").expect("search");
        assert_eq!(search.len(), 1);

        assert!(manager.forget(&project_id).expect("forget project"));
        let remaining = manager.list_all().expect("list all");
        assert_eq!(remaining.len(), 1);

        assert!(!manager.forget(&project_id).expect("forget missing"));
        assert!(manager.forget(&global_id).expect("forget global"));
    });
}
