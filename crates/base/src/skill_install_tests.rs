//! Unit tests for the parts of the installer that do not need a git remote:
//! the skill lookup inside a clone and the lock file's shape.

use super::*;

#[test]
fn only_plain_remotes_and_existing_directories_are_accepted_as_sources() {
    let local = tempfile::tempdir().unwrap();
    for allowed in [
        "https://github.com/owner/repo.git",
        "ssh://git@example.com/owner/repo.git",
        "file:///srv/skills/repo",
        "git@example.com:owner/repo.git",
        local.path().to_str().unwrap(),
    ] {
        assert!(check_source(allowed).is_ok(), "{allowed}");
    }
    for refused in [
        "--upload-pack=touch /tmp/x",
        "ext::sh -c touch% /tmp/x",
        "fd::17/repo",
        "http://example.com/repo.git",
        "git://example.com/repo.git",
        "/no/such/directory",
        "owner/repo",
    ] {
        assert!(check_source(refused).is_err(), "{refused}");
    }
}

#[test]
fn a_plain_folder_is_copied_without_git() {
    let _lock = crate::storage::lock_test_env();
    let previous = std::env::var_os("HORON_HOME");
    let home = tempfile::tempdir().unwrap();
    crate::env::set_var("HORON_HOME", home.path());
    let source = tempfile::tempdir().unwrap();
    let skill = source.path().join("notes");
    std::fs::create_dir_all(skill.join("scripts")).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: notes\ndescription: Take notes\n---\nBody\n",
    )
    .unwrap();
    std::fs::write(skill.join("scripts/run.sh"), "true\n").unwrap();
    let source = source.path().to_str().unwrap();

    let with_ref = install(source, Some("main"), None);
    let installed = install(source, None, None);

    match previous {
        Some(previous) => crate::env::set_var("HORON_HOME", previous),
        None => crate::env::remove_var("HORON_HOME"),
    }
    assert!(with_ref.unwrap_err().to_string().contains("not a git repository"));
    let installed = installed.unwrap();
    assert_eq!(installed.commit, "local-copy");
    assert_eq!(installed.path, home.path().join("managed-skills/notes"));
    assert!(installed.path.join("scripts/run.sh").is_file());
    assert!(skill.join("SKILL.md").is_file(), "the source stays");
}
