use super::*;

fn talk() -> Vec<Item> {
    vec![Item::User("hi".to_string()), Item::Assistant("hello".to_string())]
}

#[test]
fn a_session_with_a_conversation_names_the_resume_command() {
    assert_eq!(
        lines(Some("session_a"), &talk(), Language::En, false).as_deref(),
        Some("Resume this session with\nhoron --resume session_a\n")
    );
}

#[test]
fn the_lines_are_dimmed_unless_colour_is_off() {
    assert_eq!(
        lines(Some("session_a"), &talk(), Language::En, true).as_deref(),
        Some("\x1b[2mResume this session with\x1b[0m\n\x1b[2mhoron --resume session_a\x1b[0m\n")
    );
    assert!(color_allowed(None));
    assert!(color_allowed(Some(std::ffi::OsStr::new(""))));
    assert!(!color_allowed(Some(std::ffi::OsStr::new("1"))));
}

#[test]
fn the_header_follows_the_client_language() {
    assert_eq!(
        lines(Some("session_a"), &talk(), Language::Ko, false).as_deref(),
        Some("이 세션을 다시 열려면\nhoron --resume session_a\n")
    );
}

#[test]
fn nothing_is_printed_for_a_session_that_holds_no_message() {
    let notices = vec![Item::Notice("profile: work".to_string())];
    assert_eq!(lines(Some("session_a"), &notices, Language::En, false), None);
    assert_eq!(lines(Some("session_a"), &[], Language::En, false), None);
    assert_eq!(lines(None, &talk(), Language::En, false), None);
}
