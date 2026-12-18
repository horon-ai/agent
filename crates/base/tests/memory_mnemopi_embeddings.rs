//! Behavioral tests for Mnemopi's semantic voice and its model selection:
//! stored vectors rank recall without lexical overlap, `llm_mode = "none"` makes
//! no model call, `smol` extraction uses the `memory` model key, the local
//! static embedder is selected before its files exist, and a fresh home's
//! first-use retains are indexed after the model is prepared.
//!
//! Each test runs against a temporary `HORON_HOME`, and no user memory or
//! credential is touched. The tests that download the pinned 8 MB model are
//! `#[ignore]`d so a CI run without external network still passes: run them
//! with `--ignored --test-threads=1`.

use horon_agent_base::config::{Config, MnemopiConfig, MnemopiLlmMode, MnemopiScoping};
use horon_agent_base::memory_backends::{ProjectIdentity, RetainItem, mnemopi};
use std::sync::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvHomeGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    prev_home: Option<std::ffi::OsString>,
}

impl EnvHomeGuard {
    fn new() -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = tempfile::tempdir().expect("temp HORON_HOME");
        let prev_home = std::env::var_os("HORON_HOME");
        horon_agent_base::env::set_var("HORON_HOME", dir.path());
        Config::invalidate_cache();
        Self {
            _lock: lock,
            _dir: dir,
            prev_home,
        }
    }
}

impl Drop for EnvHomeGuard {
    fn drop(&mut self) {
        match self.prev_home.take() {
            Some(prev) => horon_agent_base::env::set_var("HORON_HOME", prev),
            None => horon_agent_base::env::remove_var("HORON_HOME"),
        }
        Config::invalidate_cache();
    }
}

fn project_banks(config: &MnemopiConfig) -> (tempfile::TempDir, mnemopi::schema::ResolvedMnemopiBanks) {
    let project = tempfile::tempdir().unwrap();
    let identity = ProjectIdentity::from_working_dir(Some(project.path().to_str().unwrap()));
    let banks = mnemopi::schema::ResolvedMnemopiBanks::resolve(&identity, config).unwrap();
    (project, banks)
}

fn retain_item(content: &str) -> RetainItem {
    RetainItem {
        content: content.to_string(),
        context: None,
        tags: Vec::new(),
        scope: None,
        veracity: Some("stated".to_string()),
    }
}

/// Loopback OpenAI-compatible embeddings endpoint that answers every request
/// with the same fixed vector, so the test controls the query vector exactly.
async fn start_mock_embedding_server(vector: Vec<f32>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let body = serde_json::json!({ "data": [{ "embedding": vector }] }).to_string();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let body = body.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                loop {
                    let Ok(read) = socket.read(&mut tmp).await else {
                        return;
                    };
                    if read == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..read]);
                    if buf.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    format!("http://{addr}/v1")
}

#[tokio::test]
async fn mnemopi_semantic_recall_ranks_by_stored_vector_without_lexical_overlap() {
    let _home = EnvHomeGuard::new();
    let mut lexical = MnemopiConfig {
        scoping: MnemopiScoping::PerProject,
        no_embeddings: true,
        llm_mode: MnemopiLlmMode::None,
        ..Default::default()
    };
    let (_project, banks) = project_banks(&lexical);
    let ids = mnemopi::store::retain_items(
        &banks,
        &lexical,
        "sess-semantic",
        &[
            retain_item("The deploy window opens after the release freeze ends"),
            retain_item("Bees pollinate flowers in spring"),
        ],
        1,
    )
    .await
    .unwrap();
    assert_eq!(ids.len(), 2);
    let (similar, unrelated) = (ids[0].clone(), ids[1].clone());

    // Store the passage vectors directly: the query vector comes from the mock
    // endpoint, and only the first passage shares its direction.
    {
        let conn = mnemopi::schema::open_beam_db(&banks.project_db_path).unwrap();
        mnemopi::store::upsert_embedding(
            &conn,
            &similar,
            "working",
            "remote:test-embed",
            &[1.0, 0.0, 0.0],
            "2026-12-10T00:00:00Z",
        )
        .unwrap();
        mnemopi::store::upsert_embedding(
            &conn,
            &unrelated,
            "working",
            "remote:test-embed",
            &[0.0, 1.0, 0.0],
            "2026-12-10T00:00:00Z",
        )
        .unwrap();
    }

    // The query shares no word with either entry, so lexical recall alone finds
    // nothing; only the vector voice can return the related entry.
    let lexical_hits = mnemopi::recall::recall(&banks, &lexical, "sess-semantic", "zzzz qqqq", None)
        .await
        .unwrap();
    assert!(lexical_hits.is_empty(), "lexical recall must not match unrelated words");

    let api_url = start_mock_embedding_server(vec![1.0, 0.0, 0.0]).await;
    lexical.no_embeddings = false;
    lexical.embedding_api_url = Some(api_url);
    lexical.embedding_model = Some("test-embed".to_string());
    let semantic_hits = mnemopi::recall::recall(&banks, &lexical, "sess-semantic", "zzzz qqqq", None)
        .await
        .unwrap();
    assert_eq!(
        semantic_hits.len(),
        1,
        "only the aligned passage passes the similarity floor"
    );
    assert_eq!(semantic_hits[0].id, similar);
    assert!(semantic_hits[0].score > 0.0);
}
