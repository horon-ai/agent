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

use horon_agent_base::config::{Config, MnemopiConfig, MnemopiEmbeddingVariant, MnemopiLlmMode, MnemopiScoping};
use horon_agent_base::memory_backends::{ProjectIdentity, RetainItem, mnemopi};
use horon_agent_base::message::{Message, StreamEvent, ToolDefinition};
use horon_agent_base::provider::{EventStream, Provider, set_active_provider};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvHomeGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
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
            dir,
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

fn local_static_config() -> MnemopiConfig {
    MnemopiConfig {
        scoping: MnemopiScoping::PerProject,
        no_embeddings: false,
        llm_mode: MnemopiLlmMode::None,
        embedding_api_url: None,
        embedding_api_key: None,
        embedding_model: None,
        ..Default::default()
    }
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

struct RecordingProvider {
    calls: Arc<AtomicUsize>,
    selected: Arc<Mutex<Vec<String>>>,
    model: Mutex<String>,
    reply: String,
}

impl RecordingProvider {
    fn new(reply: &str) -> Self {
        Self {
            calls: Arc::new(AtomicUsize::new(0)),
            selected: Arc::new(Mutex::new(Vec::new())),
            model: Mutex::new("recording-memory-model".to_string()),
            reply: reply.to_string(),
        }
    }
}

#[async_trait::async_trait]
impl Provider for RecordingProvider {
    async fn complete(
        &self,
        _messages: &[Message],
        _tools: &[ToolDefinition],
        _system: &str,
        _resume_session_id: Option<&str>,
    ) -> anyhow::Result<EventStream> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(Box::pin(futures::stream::iter(vec![Ok(StreamEvent::TextDelta(
            self.reply.clone(),
        ))])))
    }

    fn name(&self) -> &str {
        "recording-memory"
    }

    fn model(&self) -> String {
        self.model.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn set_model(&self, model: &str) -> anyhow::Result<()> {
        self.selected
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(model.to_string());
        *self.model.lock().unwrap_or_else(|p| p.into_inner()) = model.to_string();
        Ok(())
    }

    fn fork(&self) -> Arc<dyn Provider> {
        Arc::new(Self {
            calls: Arc::clone(&self.calls),
            selected: Arc::clone(&self.selected),
            model: Mutex::new(self.model()),
            reply: self.reply.clone(),
        })
    }
}

#[tokio::test]
async fn mnemopi_llm_mode_none_skips_extraction_and_smol_uses_the_memory_model() {
    let home = EnvHomeGuard::new();
    std::fs::write(
        home.dir.path().join("config.toml"),
        "[agents]\nmemory_model = \"memory-role-model\"\n",
    )
    .unwrap();
    Config::invalidate_cache();

    let mut config = MnemopiConfig {
        scoping: MnemopiScoping::PerProject,
        no_embeddings: true,
        llm_mode: MnemopiLlmMode::None,
        ..Default::default()
    };
    let (_project, banks) = project_banks(&config);
    let provider = Arc::new(RecordingProvider::new(r#"{"facts":[]}"#));
    let calls = Arc::clone(&provider.calls);
    let selected = Arc::clone(&provider.selected);
    set_active_provider(provider);

    // `llm_mode = "none"` makes no model call at all, even with a live provider.
    mnemopi::store::retain_items(
        &banks,
        &config,
        "sess-llm-none",
        &[retain_item("Ship the release on Friday")],
        1,
    )
    .await
    .unwrap();
    let none_outcome = mnemopi::consolidate::run_sleep_consolidation(&banks, &config)
        .await
        .unwrap();
    assert_eq!(none_outcome.promoted, 1, "promotion stays local");
    assert_eq!(none_outcome.facts_extracted, 0);
    assert_eq!(calls.load(Ordering::SeqCst), 0, "llm_mode none must not call a model");

    // `smol` sends extraction through the `memory` workload key.
    mnemopi::store::retain_items(
        &banks,
        &config,
        "sess-llm-smol",
        &[retain_item("Prefer durable storage over cached writes")],
        2,
    )
    .await
    .unwrap();
    config.llm_mode = MnemopiLlmMode::Smol;
    let smol_outcome = mnemopi::consolidate::run_sleep_consolidation(&banks, &config)
        .await
        .unwrap();
    assert_eq!(smol_outcome.promoted, 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "smol extraction calls the model once");
    assert_eq!(
        *selected.lock().unwrap_or_else(|p| p.into_inner()),
        vec!["memory-role-model".to_string()],
        "[agents] memory_model must select the extraction model"
    );
}

#[test]
fn mnemopi_selects_the_local_static_model_without_model_files() {
    let home = EnvHomeGuard::new();
    assert!(
        !home.dir.path().join("models/potion-base-2M").exists(),
        "the fixture starts with no model files"
    );
    let config = local_static_config();
    match mnemopi::store::MnemopiEmbedder::from_config(&config) {
        mnemopi::store::MnemopiEmbedder::LocalStatic { model_id, variant } => {
            assert_eq!(variant, MnemopiEmbeddingVariant::En);
            assert_eq!(model_id, mnemopi::static_embed::model_id(variant));
        }
        other => panic!("a missing model must be prepared on first use, got {other:?}"),
    }
    let mut multilingual = local_static_config();
    multilingual.embedding_variant = MnemopiEmbeddingVariant::Multilingual;
    match mnemopi::store::MnemopiEmbedder::from_config(&multilingual) {
        mnemopi::store::MnemopiEmbedder::LocalStatic { model_id, variant } => {
            assert_eq!(variant, MnemopiEmbeddingVariant::Multilingual);
            assert_eq!(model_id, mnemopi::static_embed::model_id(variant));
            assert!(model_id.contains("multilingual"));
        }
        other => panic!("the multilingual variant must select its own model, got {other:?}"),
    }
}

/// Deterministic parser and pooling check against a two-dimensional synthetic
/// table, so CI proves the safetensors/WordPiece/mean-pool code without a
/// network download.
#[test]
fn mnemopi_static_pooling_mean_pools_wordpiece_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let header = r#"{"embeddings":{"dtype":"F32","shape":[6,2],"data_offsets":[0,48]}}"#;
    let mut tensors = Vec::new();
    tensors.extend_from_slice(&(header.len() as u64).to_le_bytes());
    tensors.extend_from_slice(header.as_bytes());
    // Rows: [PAD]=0, [UNK]=0, cat=[1,0], dog=[0,1], ##s=[0,1], "."=[0.5,0.5].
    for value in [0.0f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.5, 0.5] {
        tensors.extend_from_slice(&value.to_le_bytes());
    }
    std::fs::write(dir.path().join("model.safetensors"), &tensors).unwrap();
    let tokenizer = r###"{"model":{"unk_token":"[UNK]","continuing_subword_prefix":"##","max_input_chars_per_word":100,"vocab":{"[PAD]":0,"[UNK]":1,"cat":2,"dog":3,"##s":4,".":5}}}"###;
    std::fs::write(dir.path().join("tokenizer.json"), tokenizer).unwrap();

    let model = mnemopi::static_embed::StaticModel::load_from_dir(dir.path()).unwrap();
    // "cats" splits into "cat" + "##s": rows [1,0] and [0,1] mean to [0.5,0.5],
    // then L2-normalize.
    let vector = model.embed("cats");
    assert_eq!(vector.len(), 2);
    let expected = 0.5 / 0.5f32.hypot(0.5);
    assert!((vector[0] - expected).abs() < 1e-6, "{vector:?}");
    assert!((vector[1] - expected).abs() < 1e-6, "{vector:?}");
    // An unknown word has no usable tokens, so the vector is all zeros and
    // cosine similarity cannot invent a match.
    assert_eq!(model.embed("zzzz"), vec![0.0, 0.0]);
    // A known whole word pools alone.
    let cat = model.embed("cat");
    assert!((cat[0] - 1.0).abs() < 1e-6 && cat[1].abs() < 1e-6, "{cat:?}");
}

/// A fresh home: the first retained memory lands before the local model is
/// ready, so it starts without a vector. The next recall waits for the model,
/// backfills that row, and answers a query that shares no word with it. The
/// downloaded model must also rank paraphrases above unrelated text.
#[tokio::test]
#[ignore = "downloads the pinned model from the network; run with --ignored --test-threads=1"]
async fn mnemopi_first_use_retains_are_indexed_and_semantically_recalled() {
    let _home = EnvHomeGuard::new();
    let config = local_static_config();
    let (_project, banks) = project_banks(&config);
    let ids = mnemopi::store::retain_items(&banks, &config, "sess-first", &[retain_item("I love my automobile")], 1)
        .await
        .unwrap();
    let stored = embedding_count(&banks, &ids[0], config.embedding_variant);
    assert_eq!(stored, 0, "the first retain lands before the model is ready");

    wait_for_local_model(config.embedding_variant, 180).await;

    // "car" shares no word with "automobile", so only the vector voice (after
    // the delayed index pass) can return this memory.
    let hits = mnemopi::recall::recall(&banks, &config, "sess-first", "car", None)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1, "the backfilled row must be recalled, got {hits:?}");
    assert_eq!(hits[0].id, ids[0]);
    assert_eq!(
        embedding_count(&banks, &ids[0], config.embedding_variant),
        1,
        "recall indexes first-use retains"
    );

    let pairs = [
        (
            "how do I set the cargo build profile",
            "The build uses the selfdev cargo profile",
            "Bees pollinate flowers in spring",
        ),
        (
            "refund my payment",
            "money back for my purchase",
            "the weather is sunny today",
        ),
        ("car", "automobile", "banana"),
    ];
    for (query, related, unrelated) in pairs {
        let query = local_vector(query, config.embedding_variant);
        let related = local_vector(related, config.embedding_variant);
        let unrelated = local_vector(unrelated, config.embedding_variant);
        let close = cosine(&query, &related);
        let far = cosine(&query, &unrelated);
        assert!(close > far + 0.2, "related {close:.3} should beat unrelated {far:.3}");
    }
    let norm = local_vector("database migration failed", config.embedding_variant)
        .iter()
        .map(|value| value * value)
        .sum::<f32>()
        .sqrt();
    assert!((norm - 1.0).abs() < 1e-4, "vectors must stay L2-normalized, got {norm}");
}

fn embedding_count(banks: &mnemopi::schema::ResolvedMnemopiBanks, id: &str, variant: MnemopiEmbeddingVariant) -> i64 {
    let conn = mnemopi::schema::open_beam_db(&banks.project_db_path).unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM memory_embeddings WHERE memory_id = ?1 AND model_id = ?2",
        rusqlite::params![id, mnemopi::static_embed::model_id(variant)],
        |row| row.get(0),
    )
    .unwrap()
}

async fn wait_for_local_model(variant: MnemopiEmbeddingVariant, timeout_secs: u64) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        match mnemopi::static_embed::embed("ready check", variant) {
            mnemopi::static_embed::EmbedOutcome::Vector(_) => return,
            mnemopi::static_embed::EmbedOutcome::Preparing => {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the local static model did not become ready within 180s"
                );
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            mnemopi::static_embed::EmbedOutcome::Failed(err) => {
                panic!("local static model preparation failed: {err}")
            }
        }
    }
}

fn local_vector(text: &str, variant: MnemopiEmbeddingVariant) -> Vec<f32> {
    match mnemopi::static_embed::embed(text, variant) {
        mnemopi::static_embed::EmbedOutcome::Vector(vector) => vector,
        mnemopi::static_embed::EmbedOutcome::Preparing => panic!("model still preparing for {text:?}"),
        mnemopi::static_embed::EmbedOutcome::Failed(err) => panic!("model failed: {err}"),
    }
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Explicit `embedding_variant = "multilingual"`: Korean text gets real tokens,
/// a no-overlap Korean query finds the retained memory, and Korean paraphrases
/// rank above unrelated sentences.
#[tokio::test]
#[ignore = "downloads the 256 MB multilingual model; run with --ignored --test-threads=1"]
async fn mnemopi_multilingual_variant_recalls_korean_without_lexical_overlap() {
    let _home = EnvHomeGuard::new();
    let mut config = local_static_config();
    config.embedding_variant = MnemopiEmbeddingVariant::Multilingual;
    let variant = config.embedding_variant;
    let (_project, banks) = project_banks(&config);
    wait_for_local_model(variant, 600).await;

    let ids = mnemopi::store::retain_items(&banks, &config, "sess-ko", &[retain_item("자동차")], 1)
        .await
        .unwrap();
    assert_eq!(
        embedding_count(&banks, &ids[0], variant),
        1,
        "the multilingual model must embed Korean text"
    );

    // "승용차" shares no substring with "자동차"; only the vector voice can match.
    let hits = mnemopi::recall::recall(&banks, &config, "sess-ko", "승용차", None)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1, "Korean semantic recall must find the row: {hits:?}");
    assert_eq!(hits[0].id, ids[0]);

    let pairs = [
        ("자동차", "자동차를 좋아해", "벌은 꽃을 수분한다"),
        ("고양이", "고양이가 소파에서 잔다", "데이터베이스 마이그레이션"),
        ("회의 일정", "내일 회의는 몇 시야", "강아지가 공원에서 뛰어논다"),
    ];
    for (query, related, unrelated) in pairs {
        let query = local_vector(query, variant);
        let related = local_vector(related, variant);
        let unrelated = local_vector(unrelated, variant);
        let close = cosine(&query, &related);
        let far = cosine(&query, &unrelated);
        assert!(
            close > far + 0.2,
            "{related:?} {close:.3} should beat {unrelated:?} {far:.3}"
        );
    }
}

const HELPER_MODE: &str = "MNEMOPI_STATIC_HELPER";
const HELPER_PROJECT: &str = "MNEMOPI_STATIC_PROJECT";
const HELPER_OUT: &str = "MNEMOPI_STATIC_OUT";

/// Child-process helper for the restart test. It is ignored so the default
/// suite never spends a process on it; the restart test spawns this binary with
/// `--ignored --exact` and an explicit mode.
#[test]
#[ignore = "child-process helper; the restart test spawns it with its own environment"]
fn mnemopi_static_cross_process_helper() {
    let Ok(mode) = std::env::var(HELPER_MODE) else {
        return;
    };
    let project = std::env::var(HELPER_PROJECT).expect("helper project directory");
    let out = std::env::var(HELPER_OUT).expect("helper output file");
    let text = std::env::var("MNEMOPI_STATIC_TEXT").expect("helper retained text");
    let query = std::env::var("MNEMOPI_STATIC_QUERY").expect("helper query");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("helper runtime");
    runtime.block_on(async {
        let variant = if std::env::var("MNEMOPI_STATIC_VARIANT").as_deref() == Ok("multilingual") {
            MnemopiEmbeddingVariant::Multilingual
        } else {
            MnemopiEmbeddingVariant::En
        };
        let identity = ProjectIdentity::from_working_dir(Some(&project));
        let mut config = local_static_config();
        config.embedding_variant = variant;
        let banks = mnemopi::schema::ResolvedMnemopiBanks::resolve(&identity, &config).unwrap();
        match mode.as_str() {
            "retain" => {
                // Download once in this process so the next process starts with
                // the model already on disk.
                let timeout = if variant == MnemopiEmbeddingVariant::Multilingual {
                    600
                } else {
                    180
                };
                wait_for_local_model(variant, timeout).await;
                let ids = mnemopi::store::retain_items(&banks, &config, "sess-cross", &[retain_item(&text)], 1)
                    .await
                    .unwrap();
                std::fs::write(&out, &ids[0]).unwrap();
            }
            "recall" => {
                let id = std::fs::read_to_string(&out).unwrap();
                // A fresh process loads the downloaded files synchronously; no
                // download is needed for this query.
                let hits = mnemopi::recall::recall(&banks, &config, "sess-cross", &query, None)
                    .await
                    .unwrap();
                let matched = hits.iter().any(|hit| hit.id == id.trim());
                std::fs::write(&out, format!("{matched} {}\n", hits.len())).unwrap();
            }
            other => panic!("unknown helper mode {other}"),
        }
    });
}

struct RestartCase {
    variant: MnemopiEmbeddingVariant,
    model_dir: &'static str,
    text: &'static str,
    query: &'static str,
}

/// Two processes, one home: the first downloads the model and retains a
/// memory; the second is forced offline with a dead proxy and must still recall
/// that memory for a query sharing no word with it. Runs for the default English
/// model and for the explicitly selected multilingual model (Korean pair).
#[test]
#[ignore = "downloads the pinned models in child processes; run with --ignored --test-threads=1"]
fn mnemopi_restart_uses_the_downloaded_model_without_network() {
    let home = EnvHomeGuard::new();
    let binary = std::env::current_exe().unwrap();
    let cases = [
        RestartCase {
            variant: MnemopiEmbeddingVariant::En,
            model_dir: "potion-base-2M",
            text: "I love my automobile",
            query: "car",
        },
        RestartCase {
            variant: MnemopiEmbeddingVariant::Multilingual,
            model_dir: "blink-multilingual-64M",
            text: "자동차",
            query: "승용차",
        },
    ];
    for case in cases {
        let project = tempfile::tempdir().unwrap();
        let out = home.dir.path().join(format!("cross-process-{}", case.model_dir));
        let run = |mode: &str, offline: bool| {
            let mut command = std::process::Command::new(&binary);
            command
                .args([
                    "--ignored",
                    "--exact",
                    "mnemopi_static_cross_process_helper",
                    "--test-threads=1",
                ])
                .env("HORON_HOME", home.dir.path())
                .env(HELPER_MODE, mode)
                .env(HELPER_PROJECT, project.path())
                .env(HELPER_OUT, &out)
                .env("MNEMOPI_STATIC_VARIANT", case.variant.as_str())
                .env("MNEMOPI_STATIC_TEXT", case.text)
                .env("MNEMOPI_STATIC_QUERY", case.query);
            if offline {
                for key in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
                    command.env(key, "http://127.0.0.1:9");
                }
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "helper {mode} for {} failed: {}\n{}",
                case.model_dir,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        };

        run("retain", false);
        assert!(
            home.dir
                .path()
                .join("models")
                .join(case.model_dir)
                .join("model.safetensors")
                .is_file(),
            "the first process must leave the {} model on disk",
            case.model_dir
        );
        run("recall", true);
        let result = std::fs::read_to_string(&out).unwrap();
        assert!(
            result.trim().starts_with("true "),
            "an offline restart must recall the {} row, got {result:?}",
            case.model_dir
        );
    }
}
