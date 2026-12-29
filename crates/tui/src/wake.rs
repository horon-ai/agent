//! A queue that wakes the thread reading it.
//!
//! The client's two long-lived threads each wait for more than one thing: the
//! frame loop for keys and for the harness, the bridge for commands and for the
//! event stream. Neither can block on one of them, so both read everything that
//! is ready and then park, and whoever adds something unparks them.

use std::sync::mpsc::{SendError, Sender};
use std::thread::Thread;

/// The sending end of a queue whose reader parks.
#[derive(Debug)]
pub struct Waking<T> {
    queue: Option<Sender<T>>,
    reader: Thread,
}

impl<T> Waking<T> {
    /// Wake `reader` for everything sent into `queue`.
    pub fn new(queue: Sender<T>, reader: Thread) -> Self {
        Self {
            queue: Some(queue),
            reader,
        }
    }

    /// Queue `item` and wake the reader.
    pub fn send(&self, item: T) -> Result<(), SendError<T>> {
        let Some(queue) = self.queue.as_ref() else {
            return Err(SendError(item));
        };
        queue.send(item)?;
        self.reader.unpark();
        Ok(())
    }
}

impl<T> Clone for Waking<T> {
    fn clone(&self) -> Self {
        Self {
            queue: self.queue.clone(),
            reader: self.reader.clone(),
        }
    }
}

impl<T> Drop for Waking<T> {
    fn drop(&mut self) {
        // Release the sender before unparking so a parked reader observes
        // `TryRecvError::Disconnected` immediately upon waking.
        self.queue.take();
        self.reader.unpark();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    use super::Waking;

    #[test]
    fn a_parked_reader_gets_an_item_at_once() {
        let (queue, items) = mpsc::channel();
        let sender = Waking::new(queue, thread::current());
        let started = Instant::now();
        let other = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            sender.send("hello").expect("the reader is there");
        });
        let item = loop {
            match items.try_recv() {
                Ok(item) => break item,
                Err(_) => thread::park_timeout(Duration::from_secs(30)),
            }
        };
        assert_eq!(item, "hello");
        assert!(started.elapsed() < Duration::from_secs(10));
        other.join().expect("the sender ends");
    }

    #[test]
    fn dropping_the_last_sender_wakes_a_parked_reader() {
        let (queue, items) = mpsc::channel::<&str>();
        let sender = Waking::new(queue, thread::current());
        let started = Instant::now();
        let other = thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            drop(sender);
        });
        loop {
            match items.try_recv() {
                Err(mpsc::TryRecvError::Disconnected) => break,
                Err(mpsc::TryRecvError::Empty) => thread::park_timeout(Duration::from_secs(30)),
                Ok(unexpected) => panic!("unexpected item {unexpected}"),
            }
        }
        assert!(started.elapsed() < Duration::from_secs(10));
        other.join().expect("the sender ends");
    }
}
