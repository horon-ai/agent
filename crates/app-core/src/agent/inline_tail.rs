//! Rolling live-output tail for inline swarm workers.
//!
//! The coordinator's inline gallery/dock renders a small viewport of each
//! worker's recent activity. Streaming only the in-progress assistant text
//! had two failure modes:
//!
//! 1. Workers spend most wall-clock time inside tool calls, during which no
//!    text streams, so the viewport froze on stale prose for the duration.
//! 2. `text_content` resets on every API call, so the viewport blanked at
//!    each turn/continuation boundary.
//!
//! [`InlineTailBuffer`] fixes both: it keeps a rolling, capped buffer of
//! *committed* activity lines (finished text segments and tool markers) that
//! survives across turns, plus the current *live* streaming text segment.
//! Tool executions are interleaved as `⚙ name · summary` markers, updated in
//! place with a duration or error state on completion.
//!
//! An editor that watches the coordinator gets the worker's tool calls instead,
//! through the [`ChildFeed`] kept here as well.

use super::Agent;
use crate::protocol::ServerEvent;
use crate::tool::acp_session::child_feed::ChildFeed;
use anyhow::Result;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::mpsc;

/// Max committed lines retained (matches the gallery viewport budget).
const MAX_LINES: usize = 14;
/// Max total characters in the rendered tail (bus payload cap).
const MAX_CHARS: usize = 1400;
/// Max characters of a tool marker's input summary.
const MAX_SUMMARY_CHARS: usize = 60;

/// Rolling tail of a worker's recent activity: committed lines (text +
/// tool markers) plus the live in-progress assistant text.
#[derive(Debug, Default)]
pub(crate) struct InlineTailBuffer {
    inner: Option<Box<InlineTailBufferInner>>,
}

#[derive(Debug, Default)]
struct InlineTailBufferInner {
    /// Finished activity lines, oldest first, capped to [`MAX_LINES`].
    committed: VecDeque<String>,
    /// In-progress assistant text for the current stream (replaced wholesale
    /// on every delta, committed at message end, discarded on rollback).
    live: String,
    /// Whether the last committed line is an in-flight tool marker that
    /// [`InlineTailBuffer::finish_tool`] should update in place.
    pending_tool_marker: bool,
    /// Shows this worker to the editor that watches its parent.
    child_feed: Option<Arc<Mutex<ChildFeed>>>,
}

impl Agent {
    /// Run the turn, letting the feed of a watched swarm worker see its events
    /// before they go on to `event_tx`.
    pub(super) async fn run_watched_turn(&mut self, event_tx: mpsc::UnboundedSender<ServerEvent>) -> Result<()> {
        let Some(feed) = self
            .inline_tail
            .inner
            .as_deref()
            .and_then(|inner| inner.child_feed.clone())
        else {
            return self.run_turn_streaming_mpsc(event_tx).await;
        };
        let feed = || feed.lock().unwrap_or_else(PoisonError::into_inner);
        let mut listening = true;
        let mut forward = |event| {
            feed().observe(&event);
            listening = listening && event_tx.send(event).is_ok();
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let result = {
            let mut turn = std::pin::pin!(self.run_turn_streaming_mpsc(tx));
            loop {
                tokio::select! {
                    biased;
                    Some(event) = rx.recv() => forward(event),
                    result = &mut turn => break result,
                }
            }
        };
        while let Ok(event) = rx.try_recv() {
            forward(event);
        }
        feed().flush();
        // A tool moved to the background can outlive the turn with a sender.
        if !rx.is_closed() {
            tokio::spawn(async move {
                while let Some(event) = rx.recv().await {
                    if event_tx.send(event).is_err() {
                        break;
                    }
                }
            });
        }
        result
    }

    /// Show this swarm worker, started by `parent`, to the editor watching it.
    pub(crate) fn set_child_feed(&mut self, feed: Option<ChildFeed>) {
        match feed {
            Some(feed) => {
                self.inline_tail.inner.get_or_insert_with(Box::default).child_feed = Some(Arc::new(Mutex::new(feed)));
            }
            None => {
                if let Some(inner) = self.inline_tail.inner.as_deref_mut() {
                    inner.child_feed = None;
                }
            }
        }
    }
}

impl InlineTailBuffer {
    /// Replace the live streaming text with the accumulated `text` so far.
    pub(crate) fn set_live(&mut self, text: &str) {
        if text.is_empty() && self.inner.is_none() {
            return;
        }
        let inner = self.inner.get_or_insert_with(Box::default);
        inner.live.clear();
        inner.live.push_str(text);
    }

    /// Commit the live text into the rolling buffer (end of a message) and
    /// clear it. Empty/whitespace-only live text is discarded.
    pub(crate) fn commit_live(&mut self) {
        let Some(inner) = self.inner.as_deref_mut() else {
            return;
        };
        let live = std::mem::take(&mut inner.live);
        for line in live.lines().filter(|l| !l.trim().is_empty()) {
            inner.push_committed(line.to_string());
        }
    }

    /// Discard the live text (mid-stream retry rollback replays from the top).
    pub(crate) fn clear_live(&mut self) {
        if let Some(inner) = self.inner.as_deref_mut() {
            inner.live.clear();
        }
    }

    /// Record a tool execution starting. Any live text is committed first so
    /// ordering in the tail matches what actually happened.
    pub(crate) fn start_tool(&mut self, name: &str, input: &serde_json::Value) {
        self.commit_live();
        let summary = tool_marker_summary(name, input);
        let marker = if summary.is_empty() {
            format!("⚙ {name}")
        } else {
            format!("⚙ {name} · {summary}")
        };
        let inner = self.inner.get_or_insert_with(Box::default);
        inner.push_committed(marker);
        inner.pending_tool_marker = true;
    }

    /// Record the in-flight tool finishing, updating its marker in place with
    /// a duration (and error flag). If the marker was already evicted by
    /// buffer pressure, this is a no-op.
    pub(crate) fn finish_tool(&mut self, elapsed_secs: f64, is_error: bool) {
        let Some(inner) = self.inner.as_deref_mut() else {
            return;
        };
        if !inner.pending_tool_marker {
            return;
        }
        inner.pending_tool_marker = false;
        if let Some(last) = inner.committed.back_mut() {
            let status = if is_error { " ✗" } else { "" };
            last.push_str(&format!(" ({}){status}", humanize_secs(elapsed_secs)));
        }
    }

    /// Render the tail for the bus: committed lines then live lines, bounded
    /// to the last [`MAX_LINES`] lines / [`MAX_CHARS`] chars.
    pub(crate) fn render(&self) -> String {
        let Some(inner) = self.inner.as_deref() else {
            return String::new();
        };
        let live_lines = inner.live.lines().filter(|l| !l.trim().is_empty()).collect::<Vec<_>>();
        let mut lines: Vec<&str> = inner.committed.iter().map(String::as_str).chain(live_lines).collect();
        if lines.len() > MAX_LINES {
            lines.drain(..lines.len() - MAX_LINES);
        }
        let mut tail = lines.join("\n");
        if tail.len() > MAX_CHARS {
            let start = floor_char_boundary(&tail, tail.len() - MAX_CHARS);
            tail = tail[start..].to_string();
        }
        tail
    }
}

impl InlineTailBufferInner {
    fn push_committed(&mut self, line: String) {
        // A new committed line supersedes any pending in-place marker update
        // ordering (finish_tool only touches the true last line).
        self.pending_tool_marker = false;
        self.committed.push_back(line);
        while self.committed.len() > MAX_LINES {
            self.committed.pop_front();
        }
    }
}

/// Compact one-line summary of a tool's input for the activity marker.
/// Prefers the model-provided `intent`, then well-known per-tool fields.
fn tool_marker_summary(name: &str, input: &serde_json::Value) -> String {
    let raw = horon_agent_message_types::ToolCall::intent_from_input(input)
        .or_else(|| {
            let field = match name {
                "bash" => "command",
                "read" | "write" => "file_path",
                "edit" | "multiedit" => "file_path",
                "replace" => "pattern",
                "agentgrep" | "web_search" | "websearch" => "query",
                "webfetch" => "url",
                "task" | "subagent" => "description",
                _ => return None,
            };
            input.get(field).and_then(|v| v.as_str()).map(str::to_string)
        })
        .unwrap_or_default();
    let flat = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > MAX_SUMMARY_CHARS {
        let mut out: String = flat.chars().take(MAX_SUMMARY_CHARS - 1).collect();
        out.push('…');
        out
    } else {
        flat
    }
}

/// "3s" / "2m10s" style duration for tool markers.
fn humanize_secs(secs: f64) -> String {
    if secs < 10.0 {
        format!("{secs:.1}s")
    } else if secs < 60.0 {
        format!("{}s", secs as u64)
    } else {
        let total = secs as u64;
        format!("{}m{}s", total / 60, total % 60)
    }
}

/// Largest byte index `<= index` that is a UTF-8 char boundary in `text`.
fn floor_char_boundary(text: &str, index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    let mut boundary = index;
    while boundary > 0 && !text.is_char_boundary(boundary) {
        boundary -= 1;
    }
    boundary
}
