//! Local static embeddings for Mnemopi's semantic recall.
//!
//! The vector table is a public, pretrained Model2Vec model: one float32 row
//! per WordPiece token. Inference is the model's own definition — tokenize,
//! mean-pool the token rows (dropping `[UNK]`), then L2 normalize — so it needs
//! only `serde_json`, `sha2`, `reqwest` and `std`, and adds no inference
//! runtime to the agent binary. Models are not bundled: the first use downloads
//! two pinned files through a `.part` file, verifies their SHA-256, and renames
//! them into place. An offline or missing model falls back to lexical FTS5
//! recall and is retried later.
//!
//! `embedding_variant = "en"` (the default) uses `potion-base-2M` (7.6 MB).
//! `embedding_variant = "multilingual"` uses `blink-multilingual-64M`
//! (256 MB table, more than 100 languages including Korean).
//!
//! Accent stripping in the tokenizer's `BertNormalizer` (`strip_accents: null`,
//! i.e. on with `lowercase`) is not implemented for the English model, which
//! declares null; the multilingual model declares `false` and matches. The
//! model id marks each vector space so embeddings from another model are never
//! compared with these.

use crate::config::MnemopiEmbeddingVariant;
use anyhow::{Context, Result, bail};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

const MODEL_FILE: &str = "model.safetensors";
const TOKENIZER_FILE: &str = "tokenizer.json";
const RETRY_AFTER: Duration = Duration::from_secs(300);

struct ModelSpec {
    name: &'static str,
    revision: &'static str,
    model_sha: &'static str,
    tokenizer_sha: &'static str,
    model_size: u64,
    tokenizer_size: u64,
}

/// English default: 7.6 MB table, small first-use download.
const ENGLISH: ModelSpec = ModelSpec {
    name: "potion-base-2M",
    revision: "389b9f64be5aa4ae7a6bc6fe95ef20ce485ae5da",
    model_sha: "f95ffde02ad06f63ae38eb9d400038cd5ccaf8411ec3cb650c6025113f96cbb8",
    tokenizer_sha: "e67e803f624fb4d67dea1c730d06e1067e1b14d830e2c2202569e3ef0f70bb50",
    model_size: 7_559_256,
    tokenizer_size: 683_666,
};

/// Explicit `embedding_variant = "multilingual"`: 256 MB table, WordPiece over
/// more than 100 languages, mean pooling.
const MULTILINGUAL: ModelSpec = ModelSpec {
    name: "blink-multilingual-64M",
    revision: "6107aafa513a61d25f7604a2f392f1c0caeca0c9",
    model_sha: "e5709f744dde2ccdff6799e608308765cb55f7ca9287f33f38bfe2d4a965b3d0",
    tokenizer_sha: "ef35c27d219591f17dede1e0c14f4c5b9ccf5240faad4b1bb24bcbf51470b97d",
    model_size: 256_000_088,
    tokenizer_size: 11_647_800,
};

fn spec(variant: MnemopiEmbeddingVariant) -> &'static ModelSpec {
    match variant {
        MnemopiEmbeddingVariant::En => &ENGLISH,
        MnemopiEmbeddingVariant::Multilingual => &MULTILINGUAL,
    }
}

/// Stable vector-space identifier, stored beside every embedding so vectors
/// from another model are never compared with these.
pub fn model_id(variant: MnemopiEmbeddingVariant) -> String {
    format!("local:static-{}", spec(variant).name)
}

/// Result of one embedding request.
pub enum EmbedOutcome {
    /// The local model produced a vector.
    Vector(Vec<f32>),
    /// The model is being downloaded or loaded; this call used lexical recall.
    Preparing,
    /// The model could not be prepared; the message explains why.
    Failed(String),
}

enum ModelState {
    Preparing,
    Ready(Arc<StaticModel>),
    Failed { message: String, at: Instant },
}

static STATES: LazyLock<Mutex<HashMap<&'static str, ModelState>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Embed `text` with the selected local static model, starting its one-time
/// preparation on first use instead of blocking the caller.
pub fn embed(text: &str, variant: MnemopiEmbeddingVariant) -> EmbedOutcome {
    let spec = spec(variant);
    let model = match ready_model(spec) {
        Ok(model) => model,
        Err(outcome) => return outcome,
    };
    EmbedOutcome::Vector(model.embed(text))
}

fn ready_model(spec: &'static ModelSpec) -> std::result::Result<Arc<StaticModel>, EmbedOutcome> {
    let mut states = STATES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    match states.get(spec.name) {
        Some(ModelState::Ready(model)) => return Ok(Arc::clone(model)),
        Some(ModelState::Preparing) => return Err(EmbedOutcome::Preparing),
        Some(ModelState::Failed { message, at }) if at.elapsed() < RETRY_AFTER => {
            return Err(EmbedOutcome::Failed(message.clone()));
        }
        _ => {}
    }
    // The directory is resolved here, while the caller's `HORON_HOME` is current:
    // a detached worker must not read the environment after a test or session
    // changed it.
    let dir = match model_dir(spec) {
        Ok(dir) => dir,
        Err(err) => {
            let message = err.to_string();
            states.insert(
                spec.name,
                ModelState::Failed {
                    message: message.clone(),
                    at: Instant::now(),
                },
            );
            return Err(EmbedOutcome::Failed(message));
        }
    };
    // A later session in a new process finds the files already downloaded; load
    // them now so its first recall is semantic and can index rows the first
    // session retained before the model existed.
    if files_present(&dir, spec) {
        match StaticModel::load_from_dir(&dir) {
            Ok(model) => {
                let model = Arc::new(model);
                states.insert(spec.name, ModelState::Ready(Arc::clone(&model)));
                return Ok(model);
            }
            Err(err) => crate::logging::warn(&format!(
                "mnemopi: local static embedding files for {} did not load, downloading again: {err}",
                spec.name
            )),
        }
    }
    states.insert(spec.name, ModelState::Preparing);
    std::thread::spawn(move || prepare(spec, dir));
    Err(EmbedOutcome::Preparing)
}

fn files_present(dir: &Path, spec: &ModelSpec) -> bool {
    [(MODEL_FILE, spec.model_size), (TOKENIZER_FILE, spec.tokenizer_size)]
        .iter()
        .all(|(name, size)| std::fs::metadata(dir.join(name)).is_ok_and(|meta| meta.len() == *size))
}

fn prepare(spec: &'static ModelSpec, dir: PathBuf) {
    let result = prepare_model(&dir, spec);
    let mut states = STATES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    states.insert(
        spec.name,
        match result {
            Ok(model) => {
                crate::logging::info(&format!("mnemopi: local static embedding model ready ({})", spec.name));
                ModelState::Ready(Arc::new(model))
            }
            Err(err) => {
                let message = err.to_string();
                crate::logging::warn(&format!(
                    "mnemopi: local static embedding model {} unavailable, lexical recall stays active: {message}",
                    spec.name
                ));
                ModelState::Failed {
                    message,
                    at: Instant::now(),
                }
            }
        },
    );
}

fn prepare_model(dir: &Path, spec: &ModelSpec) -> Result<StaticModel> {
    ensure_files(dir, spec)?;
    StaticModel::load_from_dir(dir)
}

fn model_dir(spec: &ModelSpec) -> Result<PathBuf> {
    let dir = crate::storage::horon_agent_dir()?.join("models").join(spec.name);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Download whichever pinned files are missing or fail their checksum.
fn ensure_files(dir: &Path, spec: &ModelSpec) -> Result<()> {
    let model_url = format!(
        "https://huggingface.co/minishlab/{}/resolve/{}/{}",
        spec.name, spec.revision, MODEL_FILE
    );
    let tokenizer_url = format!(
        "https://huggingface.co/minishlab/{}/resolve/{}/{}",
        spec.name, spec.revision, TOKENIZER_FILE
    );
    let mut missing = Vec::new();
    for (name, bytes, sha) in [
        (MODEL_FILE, spec.model_size, spec.model_sha),
        (TOKENIZER_FILE, spec.tokenizer_size, spec.tokenizer_sha),
    ] {
        let path = dir.join(name);
        if file_matches(&path, bytes, sha) {
            continue;
        }
        missing.push((path, name, bytes));
    }
    if missing.is_empty() {
        return Ok(());
    }
    let client = reqwest::blocking::Client::builder()
        .use_preconfigured_tls(horon_agent_platform::tls_client_config().as_ref().clone())
        .user_agent(concat!("horon-agent/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(300))
        .build()?;
    for (path, name, bytes) in missing {
        let (url, sha) = if name == MODEL_FILE {
            (&model_url, spec.model_sha)
        } else {
            (&tokenizer_url, spec.tokenizer_sha)
        };
        download(&client, url, &path, bytes, sha).with_context(|| format!("download {name}"))?;
    }
    Ok(())
}

fn file_matches(path: &Path, expected_size: u64, expected_sha: &str) -> bool {
    if !std::fs::metadata(path).is_ok_and(|meta| meta.len() == expected_size) {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => hasher.update(&buffer[..read]),
            Err(_) => return false,
        }
    }
    hex_digest(hasher.finalize()) == expected_sha
}

/// Per-process temp files, so two processes preparing the same model never
/// write the same `.part` path.
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn unique_part_path(path: &Path) -> PathBuf {
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::SeqCst);
    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("download");
    path.with_file_name(format!(".{name}.{}.{sequence}.part", std::process::id()))
}

/// Stream the response into a unique `.part` file, hashing while writing. The
/// file is published only after both the expected size and SHA-256 match; a
/// failure removes the partial file and leaves no other copy in memory.
fn download(
    client: &reqwest::blocking::Client,
    url: &str,
    path: &Path,
    expected_size: u64,
    expected_sha: &str,
) -> Result<()> {
    let mut response = client.get(url).send()?;
    if !response.status().is_success() {
        bail!("HTTP {}", response.status());
    }
    if let Some(length) = response.content_length()
        && length != expected_size
    {
        bail!("content length {length} does not match the pinned {expected_size} bytes");
    }
    let part = unique_part_path(path);
    let result = (|| -> Result<()> {
        let mut file = std::fs::File::create(&part)?;
        let mut hasher = Sha256::new();
        let mut written = 0u64;
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let read = response.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            written = written.saturating_add(read as u64);
            if written > expected_size {
                bail!("download exceeded the pinned {expected_size} bytes");
            }
            hasher.update(&buffer[..read]);
            file.write_all(&buffer[..read])?;
        }
        if written != expected_size {
            bail!("download size {written} does not match the pinned {expected_size} bytes");
        }
        let actual = hex_digest(hasher.finalize());
        if actual != expected_sha {
            bail!("checksum mismatch: expected {expected_sha}, got {actual}");
        }
        file.sync_all()?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            std::fs::rename(&part, path)?;
            Ok(())
        }
        Err(err) => {
            if let Err(remove_err) = std::fs::remove_file(&part) {
                crate::logging::debug(&format!(
                    "mnemopi: could not remove partial download {}: {remove_err}",
                    part.display()
                ));
            }
            Err(err)
        }
    }
}

fn hex_digest(digest: impl AsRef<[u8]>) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in digest.as_ref() {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// One loaded model: the pooled vector table plus the WordPiece vocabulary.
pub struct StaticModel {
    vocab: HashMap<String, u32>,
    unk_id: u32,
    prefix: String,
    max_chars: usize,
    dim: usize,
    vectors: Vec<f32>,
}

impl StaticModel {
    /// Load `model.safetensors` and `tokenizer.json` from `dir`.
    pub fn load_from_dir(dir: &Path) -> Result<Self> {
        // Read the header, then stream the tensor payload straight into the
        // float table: the 256 MB multilingual model must not exist twice in RAM.
        let mut tensors = std::fs::File::open(dir.join(MODEL_FILE)).context("open model.safetensors")?;
        let file_len = tensors.metadata()?.len();
        let mut head = [0u8; 8];
        tensors
            .read_exact(&mut head)
            .context("model.safetensors is shorter than its header length")?;
        let header_len = u64::from_le_bytes(head) as usize;
        if header_len == 0 || header_len > 16 * 1024 * 1024 || 8u64.saturating_add(header_len as u64) > file_len {
            bail!("model.safetensors header length {header_len} is out of range");
        }
        let mut header_bytes = vec![0u8; header_len];
        tensors.read_exact(&mut header_bytes)?;
        let header: Value = serde_json::from_slice(&header_bytes).context("parse model.safetensors header")?;
        let tensor = header
            .get("embeddings")
            .context("model.safetensors has no `embeddings` tensor")?;
        if tensor.get("dtype").and_then(Value::as_str) != Some("F32") {
            bail!("`embeddings` tensor is not F32");
        }
        let rows = tensor
            .pointer("/shape/0")
            .and_then(Value::as_u64)
            .context("`embeddings` tensor has no row count")? as usize;
        let dim = tensor
            .pointer("/shape/1")
            .and_then(Value::as_u64)
            .context("`embeddings` tensor has no dimension")? as usize;
        let start = tensor
            .pointer("/data_offsets/0")
            .and_then(Value::as_u64)
            .context("`embeddings` tensor has no data offset")?;
        let end = tensor
            .pointer("/data_offsets/1")
            .and_then(Value::as_u64)
            .context("`embeddings` tensor has no data end")?;
        let expected_payload = (rows as u64).saturating_mul(dim as u64).saturating_mul(4);
        if end.saturating_sub(start) != expected_payload || end > file_len.saturating_sub(8 + header_len as u64) {
            bail!("`embeddings` payload does not match its shape");
        }
        tensors.seek(SeekFrom::Start(8 + header_len as u64 + start))?;
        let mut vectors = Vec::with_capacity(rows.saturating_mul(dim));
        let mut buffer = [0u8; 64 * 1024];
        let mut remaining = expected_payload;
        while remaining > 0 {
            let want = remaining.min(buffer.len() as u64) as usize;
            tensors.read_exact(&mut buffer[..want])?;
            vectors.extend(
                buffer[..want]
                    .chunks_exact(4)
                    .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])),
            );
            remaining -= want as u64;
        }

        let tokenizer: Value =
            serde_json::from_slice(&std::fs::read(dir.join(TOKENIZER_FILE))?).context("parse tokenizer.json")?;
        let model = tokenizer.get("model").context("tokenizer.json has no `model`")?;
        let vocab_json = model
            .get("vocab")
            .and_then(Value::as_object)
            .context("tokenizer has no vocab")?;
        let mut vocab = HashMap::with_capacity(vocab_json.len());
        for (token, id) in vocab_json {
            if let Some(id) = id.as_u64() {
                vocab.insert(token.clone(), id as u32);
            }
        }
        let unk_token = model.get("unk_token").and_then(Value::as_str).unwrap_or("[UNK]");
        let unk_id = vocab
            .get(unk_token)
            .copied()
            .context("tokenizer vocab has no unk token")?;
        let prefix = model
            .get("continuing_subword_prefix")
            .and_then(Value::as_str)
            .unwrap_or("##")
            .to_string();
        let max_chars = model
            .get("max_input_chars_per_word")
            .and_then(Value::as_u64)
            .unwrap_or(100) as usize;
        if rows < vocab.len() {
            bail!("`embeddings` table is smaller than the tokenizer vocabulary");
        }
        Ok(Self {
            vocab,
            unk_id,
            prefix,
            max_chars,
            dim,
            vectors,
        })
    }

    /// Mean-pool the token vectors and L2-normalize, the model's own inference.
    pub fn embed(&self, text: &str) -> Vec<f32> {
        let ids = self.tokenize(text);
        if ids.is_empty() {
            return vec![0.0; self.dim];
        }
        let mut pooled = vec![0.0f32; self.dim];
        let mut used = 0usize;
        for id in ids {
            let start = id as usize * self.dim;
            let Some(row) = self.vectors.get(start..start + self.dim) else {
                continue;
            };
            for (slot, value) in pooled.iter_mut().zip(row) {
                *slot += value;
            }
            used += 1;
        }
        if used == 0 {
            return pooled;
        }
        let scale = used as f32;
        for value in &mut pooled {
            *value /= scale;
        }
        let norm = pooled.iter().map(|value| value * value).sum::<f32>().sqrt();
        if norm > 0.0 {
            for value in &mut pooled {
                *value /= norm;
            }
        }
        pooled
    }

    fn tokenize(&self, text: &str) -> Vec<u32> {
        let mut ids = Vec::new();
        for piece in pretokenize(&normalize(text)) {
            if let Some(&id) = self.vocab.get(&piece) {
                if id != self.unk_id {
                    ids.push(id);
                }
                continue;
            }
            for id in self.wordpiece(&piece) {
                if id != self.unk_id {
                    ids.push(id);
                }
            }
        }
        ids
    }

    fn wordpiece(&self, word: &str) -> Vec<u32> {
        let chars: Vec<char> = word.chars().collect();
        if chars.len() > self.max_chars {
            return vec![self.unk_id];
        }
        let mut ids = Vec::new();
        let mut start = 0;
        while start < chars.len() {
            let mut end = chars.len();
            let mut found = None;
            while start < end {
                let mut piece: String = chars[start..end].iter().collect();
                if start > 0 {
                    piece = format!("{}{piece}", self.prefix);
                }
                if let Some(&id) = self.vocab.get(&piece) {
                    found = Some((id, end));
                    break;
                }
                end -= 1;
            }
            let Some((id, next)) = found else {
                return vec![self.unk_id];
            };
            ids.push(id);
            start = next;
        }
        ids
    }
}

/// The tokenizer's `BertNormalizer` with `clean_text` and `lowercase`.
fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for ch in text.chars() {
        let code = ch as u32;
        if code == 0 || code == 0xFFFD {
            continue;
        }
        if ch.is_whitespace() {
            if !space {
                out.push(' ');
                space = true;
            }
            continue;
        }
        if ch.is_control() {
            continue;
        }
        space = false;
        for lower in ch.to_lowercase() {
            out.push(lower);
        }
    }
    out
}

/// The tokenizer's `BertPreTokenizer`: whitespace separates, every
/// non-alphanumeric character (including `_`, which BERT treats as punctuation)
/// is a token of its own, and a CJK ideograph is its own token.
fn pretokenize(text: &str) -> Vec<String> {
    fn flush(word: &mut String, pieces: &mut Vec<String>) {
        if !word.is_empty() {
            pieces.push(std::mem::take(word));
        }
    }
    fn is_cjk(ch: char) -> bool {
        matches!(
            ch as u32,
            0x4E00..=0x9FFF
                | 0x3400..=0x4DBF
                | 0x20000..=0x2A6DF
                | 0x2A700..=0x2B73F
                | 0x2B740..=0x2B81F
                | 0x2B820..=0x2CEAF
                | 0xF900..=0xFAFF
                | 0x2F800..=0x2FA1F
        )
    }
    let mut pieces = Vec::new();
    let mut word = String::new();
    for ch in text.chars() {
        if ch == ' ' {
            flush(&mut word, &mut pieces);
        } else if ch.is_alphanumeric() && !is_cjk(ch) {
            word.push(ch);
        } else {
            flush(&mut word, &mut pieces);
            pieces.push(ch.to_string());
        }
    }
    flush(&mut word, &mut pieces);
    pieces
}
