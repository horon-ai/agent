use super::*;

#[test]
fn names_that_could_leave_the_profile_root_are_refused() {
    for name in [
        "",
        "../work",
        "work/home",
        "Work",
        "-work",
        "work-",
        "wörk",
        &"a".repeat(33),
    ] {
        assert!(validate_name(name).is_err(), "{name:?}");
    }
}
