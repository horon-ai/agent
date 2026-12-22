use std::cell::Cell;
use std::convert::Infallible;
use std::sync::mpsc;
use std::thread;

use horon_agent_sdk::api::ApiEvent;

use super::{Incoming, Step, pump};
use crate::wake::Waking;

/// The last event of a connection and its end can both arrive right after a read
/// that found nothing. The event is what the answer ends with, so it is shown
/// before the client says that the connection closed.
#[test]
fn an_event_that_arrives_with_the_end_is_shown_first() {
    let (queue, shown) = mpsc::channel();
    let events = Waking::new(queue, thread::current());
    let ended = Cell::new(false);
    let waiting = Cell::new(None);
    let next = || {
        let event = waiting.take();
        if !ended.replace(true) {
            waiting.set(Some(ApiEvent::TextDelta {
                session_id: "s".to_owned(),
                text: "the end".to_owned(),
                message_id: None,
            }));
        }
        Ok::<_, Infallible>(event)
    };

    let mut steps = 0;
    while !matches!(pump(&events, next, || ended.get(), "s"), Step::Closed) {
        steps += 1;
        assert!(steps < 3, "the end is reported");
    }

    let shown: Vec<_> = shown.try_iter().collect();
    assert!(matches!(
        shown.as_slice(),
        [Incoming::Event(event), Incoming::Closed(_)]
            if matches!(&**event, ApiEvent::TextDelta { text, .. } if text == "the end")
    ));
}
