//! A command that starts from the login report behaves as in a login shell.

use std::process::Command;

use super::read;

/// Everything a login file can leave behind that a command could notice, after
/// output of its own.
const PROFILE: &str = r#"
echo "noise from the login file"
export EXPORTED="two  words
and a line"
export PATH="/from/the/login/file:$PATH"
plain="only in the shell"
list=(one "two three")
greet() { echo "hello $1"; }
shout() { echo "loud"; }
export -f shout
unset REMOVED
shopt -s extglob expand_aliases
alias shortcut='echo from an alias'
umask 027
"#;

const COMMAND: &str = r#"
echo "$EXPORTED|${PATH%%:*}|$plain|${#list[@]}|${list[1]}|${REMOVED-gone}|${BASH_ENV-no startup file}"
greet you
bash -c shout
shortcut
umask
case aab in +(a)b) echo extglob ;; esac
"#;

fn output(mut shell: Command, given: &[(&str, &str)]) -> String {
    let output = shell.envs(given.iter().copied()).output().expect("bash runs");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).expect("text")
}

#[tokio::test]
async fn a_command_finds_what_a_login_shell_sets_up() {
    if !horon_agent_platform::term::shell_is_posix() {
        return;
    }
    let home = tempfile::tempdir().expect("a home folder");
    std::fs::write(home.path().join(".bash_profile"), PROFILE).expect("the login file");
    let given = [
        ("HOME", home.path().to_str().expect("a printable path")),
        ("REMOVED", "still here"),
    ];
    let state = read(&given, &home.path().join("state").join("startup.bash"))
        .await
        .expect("the login files are read");

    let mut login = Command::new("bash");
    login.args(["-lc", COMMAND]);
    let expected = output(login, &given).replace("noise from the login file\n", "");
    assert!(expected.contains("an alias\n0027\nextglob\n"), "{expected}");

    let mut plain = Command::new("bash");
    plain.args(["-c", COMMAND]);
    // As the daemon does it: what the state removes is removed after the rest.
    plain.envs(given);
    state.apply(&mut plain);
    assert_eq!(output(plain, &[]), expected);
}

#[tokio::test]
async fn a_helper_the_login_files_leave_running_does_not_hold_the_report_up() {
    if !horon_agent_platform::term::shell_is_posix() {
        return;
    }
    let home = tempfile::tempdir().expect("a home folder");
    // A lingering helper and any post-exit stdout it writes must neither block
    // the report nor invalidate the sentinel.
    std::fs::write(
        home.path().join(".bash_profile"),
        "export EXPORTED=yes\n(sleep 0.05; echo daemon-ready; sleep 2) &\n",
    )
    .expect("the login file");
    let given = [("HOME", home.path().to_str().expect("a printable path"))];
    let state = read(&given, &home.path().join("state").join("startup.bash"))
        .await
        .expect("the login files are read");
    assert!(
        state
            .set
            .iter()
            .any(|(name, value)| name == "EXPORTED" && value == "yes")
    );
    let parsed = super::parse(b"noise\0HORON_AGENT_LOGIN\0EEXPORTED=yes\0Z\0daemon-ready\n")
        .expect("trailing helper output after sentinel must be ignored");
    assert_eq!(parsed.exported.get("EXPORTED").map(String::as_str), Some("yes"));
}
