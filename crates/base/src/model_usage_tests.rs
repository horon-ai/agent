use super::*;

fn route() -> ModelRoute {
    ModelRoute {
        model: "model".to_string(),
        provider: "provider".to_string(),
        api_method: "openai-api-key".to_string(),
        available: true,
        detail: String::new(),
        cheapness: None,
        usage: None,
    }
}

fn log_of(path: &Path) -> std::path::PathBuf {
    path.with_extension("sqlite3-wal")
}

/// What a power cut can leave of a ledger nothing has confirmed yet: the
/// database or its log may be cut short at any length.
#[test]
fn a_new_ledger_survives_a_power_cut() {
    let folder = tempfile::tempdir().expect("folder");
    let path = folder.path().join("model-usage-v1.sqlite3");
    let db = open(&path, 7).expect("create");
    for turn in ["one", "two"] {
        record_at(&db, turn, &route(), 8).expect("record");
    }
    drop(db);
    let (database, log) = (
        std::fs::read(&path).expect("database"),
        std::fs::read(log_of(&path)).expect("log"),
    );

    let databases = [0, database.len()];
    let logs = [0, 16, log.len() / 3, log.len() / 2, log.len() - 1, log.len()];
    for (kept, logged) in databases.into_iter().flat_map(|kept| logs.map(|logged| (kept, logged))) {
        let cut = tempfile::tempdir().expect("folder");
        let path = cut.path().join("model-usage-v1.sqlite3");
        std::fs::write(&path, &database[..kept]).expect("database");
        std::fs::write(log_of(&path), &log[..logged]).expect("log");
        let db = open(&path, 9).unwrap_or_else(|error| panic!("{kept} and {logged} bytes: {error}"));
        let usage = record_at(&db, "three", &route(), 9).expect("record");
        assert!(
            (1..=3).contains(&usage.count),
            "{kept} and {logged} bytes kept {} turns",
            usage.count
        );
        assert_eq!(usage.last_used_unix_secs, Some(9));
    }
}
