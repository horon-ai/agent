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

/// Every turn of a one-shot run opens the ledger for itself.
#[test]
fn the_log_is_emptied_once_it_is_full() {
    let folder = tempfile::tempdir().expect("folder");
    let path = folder.path().join("model-usage-v1.sqlite3");
    let (mut longest, mut emptied, mut before) = (0, 0, 0);
    for turn in 1..=200 {
        let usage = write_record(&mut None, path.clone(), &format!("turn-{turn}"), &route(), turn).expect("record");
        assert_eq!(usage.count, turn);
        let length = std::fs::metadata(log_of(&path)).expect("log").len();
        longest = longest.max(length);
        emptied += u32::from(length < before);
        before = length;
    }
    assert!(longest < 600 * 1024, "the log grew to {longest} bytes");
    assert!((1..=20).contains(&emptied), "200 turns emptied the log {emptied} times");
}

/// Lists its models only once it has been told that the session moved on.
struct SwitchedProvider {
    model: Mutex<String>,
    switched: Mutex<std::sync::mpsc::Receiver<()>>,
}

#[async_trait::async_trait]
impl Provider for SwitchedProvider {
    async fn complete(
        &self,
        _messages: &[crate::message::Message],
        _tools: &[crate::message::ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> Result<crate::provider::EventStream> {
        Ok(Box::pin(futures::stream::empty()))
    }

    fn name(&self) -> &str {
        "provider"
    }

    fn model(&self) -> String {
        self.model.lock().expect("model").clone()
    }

    fn model_routes(&self) -> Vec<ModelRoute> {
        let switched = self.switched.lock().expect("switch");
        switched
            .recv_timeout(Duration::from_secs(20))
            .expect("the model changes");
        ["served", "next"]
            .map(|model| ModelRoute {
                model: model.to_string(),
                ..route()
            })
            .into()
    }

    fn fork(&self) -> Arc<dyn Provider> {
        unreachable!("the ledger forks no provider")
    }
}

#[test]
fn a_response_counts_for_the_model_that_served_it() {
    let _lock = crate::storage::lock_test_env();
    let home = tempfile::tempdir().expect("home");
    let previous = std::env::var_os("HORON_HOME");
    crate::env::set_var("HORON_HOME", home.path());
    let (switch, switched) = std::sync::mpsc::channel();
    let provider = Arc::new(SwitchedProvider {
        model: Mutex::new("served".to_string()),
        switched: Mutex::new(switched),
    });
    let (recorded, rows) = std::sync::mpsc::channel();
    record_turn("turn", provider.clone(), None, move |route| {
        recorded.send(route).expect("the test waits");
    })
    .expect("record");

    *provider.model.lock().expect("model") = "next".to_string();
    switch.send(()).expect("the worker lists the models");
    let row = rows.recv_timeout(Duration::from_secs(20)).expect("a row");
    settle();
    match previous {
        Some(value) => crate::env::set_var("HORON_HOME", value),
        None => crate::env::remove_var("HORON_HOME"),
    }
    assert_eq!(row.model, "served");
    assert_eq!(row.usage.map(|usage| usage.count), Some(1));
}
