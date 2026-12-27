//! What the server knows of the files, kept in step with the disk.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::Client;
use super::convert::{content_hash, document_key, language_id, path_to_uri};
use crate::disk::Snapshot;
use crate::server::ServerSpec;

#[derive(Clone, Copy)]
pub(super) struct OpenedFile {
    version: i32,
    len: usize,
    hash: u64,
    /// Diagnostics generation recorded just before `version` was sent, so an
    /// unchanged file can reuse diagnostics published after `version` while
    /// still waiting when no report has arrived for `version` yet.
    baseline_generation: u64,
    /// The file as it was just before it was read; none when it was written so
    /// shortly before that a later write could look the same.
    stamp: Option<Stamp>,
}

/// Tells a file that was written again from one that was not.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    modified: SystemTime,
    len: u64,
}

impl Stamp {
    async fn of(path: &Path) -> std::io::Result<Option<Self>> {
        const RACY: Duration = Duration::from_secs(2);
        let metadata = tokio::fs::metadata(path).await?;
        let Ok(modified) = metadata.modified() else {
            return Ok(None);
        };
        let settled = modified.elapsed().is_ok_and(|age| age > RACY);
        Ok(settled.then_some(Self {
            modified,
            len: metadata.len(),
        }))
    }
}

impl Client {
    /// Bring the server up to date with the disk and make sure `path` is open,
    /// returning the diagnostics baseline generation for its active version.
    pub(super) async fn ensure_open(&self, path: &Path) -> Result<u64> {
        self.sync_opened(path).await;
        if !self.spec.watches_disk {
            self.tell_disk_changes().await?;
        }
        self.send_current(path).await
    }

    /// Tell the server about every other open file that was written or removed.
    ///
    /// For an open file the server goes by what it was sent, not by the disk, so
    /// an answer about `path` would rest on the old text of what it uses.
    async fn sync_opened(&self, path: &Path) {
        let others: Vec<(PathBuf, Option<Stamp>)> = self
            .opened
            .lock()
            .await
            .iter()
            .filter(|(other, _)| other.as_path() != path)
            .map(|(other, file)| (other.clone(), file.stamp))
            .collect();
        for (other, sent) in others {
            let outcome = match Stamp::of(&other).await {
                Ok(now) if now.is_some() && now == sent => continue,
                Ok(_) => self.send_current(&other).await.map(|_| ()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => self.close(&other).await,
                Err(error) => Err(error.into()),
            };
            if let Err(error) = outcome {
                horon_agent_logging::debug(&format!(
                    "lsp [{}]: {} was not brought up to date: {error:#}",
                    self.spec.name,
                    other.display()
                ));
            }
        }
    }

    /// Tell the server which files that are not open were written, added or
    /// removed since the last look.
    async fn tell_disk_changes(&self) -> Result<()> {
        let asked = Instant::now();
        let mut last = self.seen_on_disk.lock().await;
        // Another call looked while this one waited for the lock.
        if last.0 >= asked {
            return Ok(());
        }
        let started = Instant::now();
        let now = snapshot(&self.root, self.spec).await?;
        let mut opened = self.opened.lock().await;
        let changes: Vec<Value> = now
            .changes_since(&last.1)
            .into_iter()
            .filter(|(path, _)| !opened.contains_key(path))
            .map(|(path, change)| json!({ "uri": path_to_uri(&path), "type": change as u8 }))
            .collect();
        *last = (started, now);
        if changes.is_empty() {
            return Ok(());
        }
        self.outdate_reports(&mut opened).await;
        self.notify("workspace/didChangeWatchedFiles", json!({ "changes": changes }))
    }

    /// Take back a file that is gone from the disk.
    async fn close(&self, path: &Path) -> Result<()> {
        let mut opened = self.opened.lock().await;
        if opened.remove(path).is_none() {
            return Ok(());
        }
        self.outdate_reports(&mut opened).await;
        let uri = path_to_uri(path);
        self.news.diagnostics.lock().await.remove(&document_key(&uri));
        self.notify("textDocument/didClose", json!({ "textDocument": { "uri": uri } }))?;
        // 3 is `FileChangeType.Deleted`.
        self.notify(
            "workspace/didChangeWatchedFiles",
            json!({ "changes": [{ "uri": uri, "type": 3 }] }),
        )
    }

    /// A changed file can add or clear errors in the others, so what was
    /// reported about them until now no longer counts as current.
    async fn outdate_reports(&self, opened: &mut HashMap<PathBuf, OpenedFile>) {
        let diagnostics = self.news.diagnostics.lock().await;
        for (path, file) in opened.iter_mut() {
            if let Some(state) = diagnostics.get(&document_key(&path_to_uri(path))) {
                file.baseline_generation = state.generation;
            }
        }
    }

    /// Send the current on-disk content when new or changed, returning the
    /// diagnostics baseline generation for the active document version.
    async fn send_current(&self, path: &Path) -> Result<u64> {
        let stamp = Stamp::of(path)
            .await
            .with_context(|| format!("could not read {}", path.display()))?;
        let text = tokio::fs::read_to_string(path)
            .await
            .with_context(|| format!("could not read {}", path.display()))?;
        let (len, hash) = (text.len(), content_hash(&text));

        let mut opened = self.opened.lock().await;
        if let Some(existing) = opened.get_mut(path)
            && existing.len == len
            && existing.hash == hash
        {
            existing.stamp = stamp;
            return Ok(existing.baseline_generation);
        }

        let uri = path_to_uri(path);
        let baseline_generation = self
            .news
            .diagnostics
            .lock()
            .await
            .get(&document_key(&uri))
            .map_or(0, |s| s.generation);
        let version = match opened.get(path).copied() {
            None => {
                let doc = json!({ "uri": uri, "languageId": language_id(path), "version": 1, "text": text });
                self.notify("textDocument/didOpen", json!({ "textDocument": doc }))?;
                1
            }
            Some(existing) => {
                self.outdate_reports(&mut opened).await;
                let version = existing.version + 1;
                let params =
                    json!({ "textDocument": { "uri": uri, "version": version }, "contentChanges": [{ "text": text }] });
                self.notify("textDocument/didChange", params)?;
                version
            }
        };
        opened.insert(
            path.to_path_buf(),
            OpenedFile {
                version,
                len,
                hash,
                baseline_generation,
                stamp,
            },
        );
        Ok(baseline_generation)
    }
}

pub(super) async fn snapshot(root: &Path, spec: &'static ServerSpec) -> Result<Snapshot> {
    let root = root.to_path_buf();
    Ok(tokio::task::spawn_blocking(move || Snapshot::take(&root, spec)).await?)
}
