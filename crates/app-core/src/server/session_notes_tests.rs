//! What the observation view promises a reader: notes stay with the session
//! that made them, off means nothing is kept, repeats fold, and the cap keeps
//! its own arithmetic straight.

use super::*;

fn session() -> String {
    format!("test-notes-{}", uuid::Uuid::new_v4())
}

#[test]
fn a_note_is_only_visible_to_the_session_that_recorded_it() {
    let mine = session();
    let other = session();

    let off = view(&other);
    assert!(!off.recording, "a session that never opted in must read as off");
    record(&other, NoteKind::Work, "background_task_progress", Some("build"));
    assert!(
        view(&other).notes.is_empty(),
        "a record made before opting in must not exist"
    );

    set_recording(&mine, true);
    set_recording(&other, true);
    record(&mine, NoteKind::Work, "background_task_progress", Some("tests"));
    record(&other, NoteKind::Work, "background_task_progress", Some("build"));

    let mine_view = view(&mine);
    assert_eq!(mine_view.notes.len(), 1);
    assert_eq!(mine_view.notes[0].note, "background_task_progress · tests");
    assert_eq!(mine_view.counts.work["background_task_progress"], 1);

    let other_view = view(&other);
    assert_eq!(other_view.notes.len(), 1);
    assert_eq!(other_view.notes[0].note, "background_task_progress · build");
    assert_eq!(other_view.counts.recorded, 1);

    forget_session(&mine);
    forget_session(&other);
    assert!(!view(&mine).recording);
    assert!(view(&mine).notes.is_empty());
}
