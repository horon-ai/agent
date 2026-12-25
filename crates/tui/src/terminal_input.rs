//! What the user types, read without holding the frame loop.
//!
//! `crossterm::event::poll` sleeps until a key arrives and nothing else can end
//! that sleep, so an answer from the harness waited for its timeout. Here
//! crossterm's own reader thread waits for the terminal and unparks the loop,
//! which then parks for keys and for the harness at the same time.

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};

use crossterm::event::{Event, EventStream};
use futures_core::Stream as _;

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// The terminal's events, for the thread that made this.
pub(crate) struct TerminalInput {
    /// `None` until the first read, and while another program has the terminal.
    reader: Option<EventStream>,
    waker: Waker,
    next: Option<Event>,
}

impl TerminalInput {
    /// Events for the calling thread, which is unparked when one arrives.
    pub(crate) fn new() -> Self {
        Self {
            reader: None,
            waker: Waker::from(Arc::new(Unpark(thread::current()))),
            next: None,
        }
    }

    /// Whether [`take`](Self::take) has an event. A `false` also promises that
    /// the next event unparks the thread.
    pub(crate) fn waiting(&mut self) -> io::Result<bool> {
        let mut context = Context::from_waker(&self.waker);
        while self.next.is_none() {
            let reader = self.reader.get_or_insert_with(EventStream::new);
            match Pin::new(reader).poll_next(&mut context) {
                Poll::Ready(Some(Ok(event))) => self.next = Some(event),
                // The wake-up that ended an earlier reader, seen by this one.
                Poll::Ready(Some(Err(error))) if error.kind() == io::ErrorKind::Interrupted => {}
                Poll::Ready(Some(Err(error))) => return Err(error),
                Poll::Ready(None) | Poll::Pending => break,
            }
        }
        Ok(self.next.is_some())
    }

    /// The event [`waiting`](Self::waiting) found.
    pub(crate) fn take(&mut self) -> Option<Event> {
        self.next.take()
    }

    /// Stop reading, so another program gets the keys. The next
    /// [`waiting`](Self::waiting) reads again; until it has, crossterm cannot ask
    /// the terminal a question, because the wake-up that ends the reader here
    /// ends the wait for the answer too.
    pub(crate) fn release(&mut self) {
        self.reader = None;
    }
}
