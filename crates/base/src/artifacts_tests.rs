use super::*;

struct TempHome {
    _dir: tempfile::TempDir,
    _guard: std::sync::MutexGuard<'static, ()>,
    previous: Option<std::ffi::OsString>,
}

impl TempHome {
    fn new() -> Self {
        let guard = crate::storage::lock_test_env();
        let dir = tempfile::tempdir().expect("temp home");
        let previous = std::env::var_os("HORON_HOME");
        crate::env::set_var("HORON_HOME", dir.path());
        Self {
            _dir: dir,
            _guard: guard,
            previous,
        }
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => crate::env::set_var("HORON_HOME", value),
            None => crate::env::remove_var("HORON_HOME"),
        }
    }
}

#[test]
fn session_ids_outside_the_safe_alphabet_are_refused() {
    let _home = TempHome::new();
    assert!(save("../escape", "bash", "text").is_err());
    assert!(path("", 0).is_err());
}

#[test]
fn artifacts_saved_at_the_same_time_have_ids_of_their_own() {
    let _home = TempHome::new();
    let save_some = |tool: &'static str| -> Vec<u64> {
        (0..20)
            .map(|_| save("ses_parallel", tool, tool).expect("saved"))
            .collect()
    };
    let mut ids: Vec<u64> = std::thread::scope(|scope| {
        ["read", "bash", "grep", "eval"]
            .map(|tool| scope.spawn(move || save_some(tool)))
            .into_iter()
            .flat_map(|saves| saves.join().expect("a thread"))
            .collect()
    });
    ids.sort_unstable();
    assert_eq!(ids, (0..80).collect::<Vec<_>>());
}

#[test]
fn an_id_is_never_taken_twice_even_beside_another_process() {
    let _home = TempHome::new();
    assert_eq!(save("ses_beside", "bash", "mine").expect("saved"), 0);
    let dir = session_dir("ses_beside").expect("a folder");
    std::fs::write(dir.join("1.bash.log"), "theirs").expect("another process saves");
    std::fs::write(dir.join("7.bash.log"), "theirs").expect("another process saves");
    assert_eq!(save("ses_beside", "bash", "mine").expect("saved"), 8);
    assert_eq!(std::fs::read_to_string(dir.join("1.bash.log")).expect("kept"), "theirs");
}

#[test]
fn a_session_whose_folder_was_removed_can_save_again() {
    let _home = TempHome::new();
    save("ses_removed", "bash", "old").expect("saved");
    std::fs::remove_dir_all(session_dir("ses_removed").expect("a folder")).expect("removed");
    let id = save("ses_removed", "bash", "new").expect("saved");
    let kept = std::fs::read_to_string(path("ses_removed", id).expect("a path")).expect("kept");
    assert_eq!(kept, "new");
}

#[test]
fn saved_lists_artifacts_in_id_order_with_tool_and_size() {
    let _home = TempHome::new();
    assert!(saved("ses_empty").expect("empty").is_empty());
    let first = save("ses_list", "bash", "alpha").expect("first");
    let second = save("ses_list", "read", "beta-123").expect("second");
    assert_eq!(
        saved("ses_list").expect("saved"),
        vec![(first, "bash".to_owned(), 5), (second, "read".to_owned(), 8),]
    );
}
