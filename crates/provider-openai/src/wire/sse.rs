//! One SSE stream shared by every wire.
//!
//! The transport work is identical for all four protocols: decode chunks into
//! text without splitting a character, frame `data:` payloads, hand each payload
//! to the wire's parser, and close the stream the same way at end of body. Only
//! [`WireParser`] differs, so the framing lives here once and each wire supplies
//! a parser.

use crate::chat::transport::{redact_secret, snippet};
use crate::stream::SseFrameBuffer;
use crate::wire::tolerance::{MAX_PLAIN_BODY_BYTES, pair_surrogates};
use bytes::Bytes;
use futures::Stream;
use horon_agent_core::util::Utf8StreamDecoder;
use horon_agent_message_types::StreamEvent;
use serde_json::Value;
use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

/// Translates one wire's `data:` payloads into shared [`StreamEvent`]s.
///
/// A parser sees each payload once and may push any number of events. It also
/// sees the end of the body, which is where a protocol that has not yet seen its
/// terminal marker reports a truncated response instead of an empty one.
pub trait WireParser: Send + Unpin + 'static {
    /// One SSE `data:` payload; push zero or more events.
    fn parse(&mut self, data: &str, out: &mut VecDeque<StreamEvent>);

    /// EOF: push closing events, or a truncation [`StreamEvent::Error`] when the
    /// protocol's end marker never arrived.
    fn finish(&mut self, out: &mut VecDeque<StreamEvent>);

    /// Read a reply that came as one JSON document because the server ignored
    /// the request to stream. `false` when the document is no reply of this wire.
    fn parse_whole(&mut self, document: &Value, out: &mut VecDeque<StreamEvent>) -> bool;
}

/// An SSE body translated by `P` into shared stream events.
pub struct WireSseStream<P: WireParser> {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    framer: SseFrameBuffer,
    /// Carries incomplete multi-byte UTF-8 sequences across chunk boundaries.
    utf8: Utf8StreamDecoder,
    pending: VecDeque<StreamEvent>,
    parser: P,
    drained: bool,
    /// The body so far, kept while no event has shown up in it.
    plain_body: Option<String>,
    /// Set once the body turned out to be no reply, so its error is the only one.
    unreadable: bool,
    /// Names the wire in a transport error, e.g. `OpenAI Responses`.
    label: &'static str,
    /// Credential to keep out of any diagnostic produced while parsing.
    api_key: Option<Arc<str>>,
}

impl<P: WireParser> WireSseStream<P> {
    /// `api_key` is redacted from every error this stream reports.
    pub fn new(
        inner: impl Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
        parser: P,
        label: &'static str,
        api_key: Option<Arc<str>>,
    ) -> Self {
        Self {
            inner: Box::pin(inner),
            framer: SseFrameBuffer::new(),
            utf8: Utf8StreamDecoder::new(),
            pending: VecDeque::new(),
            parser,
            drained: false,
            plain_body: Some(String::new()),
            unreadable: false,
            label,
            api_key,
        }
    }

    /// Redact the credential from an error message this stream is about to emit.
    ///
    /// Every parser builds its own messages, so the one place that knows the key
    /// scrubs them all on the way out rather than trusting each parser to.
    fn scrub(&self, event: StreamEvent) -> StreamEvent {
        match event {
            StreamEvent::Error {
                message,
                retry_after_secs,
            } => StreamEvent::Error {
                message: redact_secret(message, self.api_key.as_deref()),
                retry_after_secs,
            },
            other => other,
        }
    }

    /// The next queued event, with any error already scrubbed.
    fn pop_pending(&mut self) -> Option<StreamEvent> {
        self.pending.pop_front().map(|event| self.scrub(event))
    }

    /// Parse every complete frame already buffered, queuing its events.
    fn drain_frames(&mut self) {
        while let Some(data) = self.framer.take_next() {
            self.plain_body = None;
            self.parser.parse(&pair_surrogates(&data), &mut self.pending);
        }
    }

    /// A body without a single event: one whole reply, or something that is no
    /// answer to this request at all, such as a proxy's sign-in page.
    fn read_plain_body(&mut self) {
        let Some(body) = self.plain_body.take() else {
            return;
        };
        let body = body.trim();
        // Every wire answers with an object, or an array of them.
        let read = serde_json::from_str::<Value>(&pair_surrogates(body)).is_ok_and(|document| {
            (document.is_object() || document.is_array()) && self.parser.parse_whole(&document, &mut self.pending)
        });
        if read || body.is_empty() {
            return;
        }
        self.unreadable = true;
        self.pending.push_back(StreamEvent::Error {
            message: format!(
                "{} server did not answer with an event stream; body={}",
                self.label,
                snippet(body, 400)
            ),
            retry_after_secs: None,
        });
    }
}

impl<P: WireParser> Stream for WireSseStream<P> {
    type Item = anyhow::Result<StreamEvent>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            if let Some(event) = this.pop_pending() {
                return Poll::Ready(Some(Ok(event)));
            }

            match this.inner.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(bytes))) => {
                    let text = this.utf8.decode(&bytes);
                    if let Some(body) = &mut this.plain_body
                        && body.len() + text.len() <= MAX_PLAIN_BODY_BYTES
                    {
                        body.push_str(&text);
                    }
                    this.framer.push_str(&text);
                    this.drain_frames();
                }
                Poll::Ready(Some(Err(error))) => {
                    let chain = anyhow::Error::new(error);
                    let message = redact_secret(
                        format!("{} stream error: {chain:#}", this.label),
                        this.api_key.as_deref(),
                    );
                    return Poll::Ready(Some(Err(anyhow::anyhow!(message))));
                }
                Poll::Ready(None) => {
                    if this.drained {
                        return Poll::Ready(None);
                    }
                    this.drained = true;
                    let tail = this.utf8.flush();
                    if !tail.is_empty() {
                        this.framer.push_str(&tail);
                    }
                    // A trailing frame without its blank line is parsed here. Its
                    // events must be queued behind everything already pending and
                    // before the closing events: returning early would skip the
                    // `finish` step below on the next poll, which then only sees
                    // `drained` and ends the stream silently.
                    if let Some(data) = this.framer.flush() {
                        this.plain_body = None;
                        this.parser.parse(&pair_surrogates(&data), &mut this.pending);
                    }
                    this.read_plain_body();
                    if !this.unreadable {
                        this.parser.finish(&mut this.pending);
                    }
                    if let Some(event) = this.pop_pending() {
                        return Poll::Ready(Some(Ok(event)));
                    }
                    return Poll::Ready(None);
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{WireParser, WireSseStream};
    use crate::chat::transport::REDACTED;
    use crate::test_support::{DEADLINE, TEST_KEY};
    use bytes::Bytes;
    use futures::StreamExt;
    use horon_agent_message_types::StreamEvent;
    use std::collections::VecDeque;
    use std::sync::Arc;

    /// Records every payload and, unless it saw the end marker, a `TextDelta`.
    struct Recorder {
        seen: Vec<String>,
        closed: bool,
    }

    impl Recorder {
        fn new() -> Self {
            Self {
                seen: Vec::new(),
                closed: false,
            }
        }
    }

    impl WireParser for Recorder {
        fn parse(&mut self, data: &str, out: &mut VecDeque<StreamEvent>) {
            self.seen.push(data.to_string());
            if data == "[DONE]" {
                self.closed = true;
                out.push_back(StreamEvent::MessageEnd {
                    stop_reason: Some("end_turn".to_string()),
                });
                return;
            }
            out.push_back(StreamEvent::TextDelta(data.to_string()));
        }

        fn finish(&mut self, out: &mut VecDeque<StreamEvent>) {
            if !self.closed {
                out.push_back(StreamEvent::Error {
                    message: format!("truncated at {TEST_KEY}"),
                    retry_after_secs: None,
                });
            }
        }

        fn parse_whole(&mut self, _document: &serde_json::Value, _out: &mut VecDeque<StreamEvent>) -> bool {
            false
        }
    }

    type Chunks = Vec<Result<Bytes, reqwest::Error>>;

    fn stream_from(chunks: Chunks, api_key: Option<&str>) -> WireSseStream<Recorder> {
        WireSseStream::new(
            futures::stream::iter(chunks),
            Recorder::new(),
            "Test wire",
            api_key.map(Arc::from),
        )
    }

    fn ok(text: &str) -> Chunks {
        vec![Ok(Bytes::from(text.to_string()))]
    }

    async fn drain(stream: &mut WireSseStream<Recorder>) -> Vec<anyhow::Result<StreamEvent>> {
        let mut events = Vec::new();
        loop {
            let next = tokio::time::timeout(DEADLINE, stream.next())
                .await
                .expect("an event within the deadline");
            match next {
                Some(event) => events.push(event),
                None => return events,
            }
        }
    }

    #[tokio::test]
    async fn an_error_a_parser_emits_is_scrubbed_of_the_credential() {
        let mut stream = stream_from(ok("data: one\n\n"), Some(TEST_KEY));
        let events = drain(&mut stream).await;
        let Ok(StreamEvent::Error { message, .. }) = &events[1] else {
            panic!("expected an error event, got {:?}", events[1]);
        };
        assert!(message.contains(REDACTED), "{message}");
        assert!(!message.contains(TEST_KEY), "{message}");
    }
}
