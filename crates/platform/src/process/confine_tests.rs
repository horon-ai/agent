//! The sandbox through the facade, with real shells on the real system.

use super::{Confinement, confine, shell_command};
use std::io::ErrorKind;
use std::path::Path;
use std::process::Output;

/// Run `script` confined to `writable`; `None` where the system has no sandbox.
fn run(script: &str, writable: &Path, network: bool) -> Option<Output> {
    let limits = Confinement {
        writable: vec![writable.to_path_buf(), writable.join("does-not-exist")],
        network,
    };
    let mut command = match confine(shell_command(script, None), &limits) {
        Ok(command) => command,
        Err(error) => {
            assert_eq!(error.kind(), ErrorKind::Unsupported, "{error}");
            assert!(
                cfg!(not(any(target_os = "linux", target_os = "macos"))),
                "this system has a sandbox: {error}"
            );
            return None;
        }
    };
    Some(command.current_dir(writable).output().expect("the confined shell runs"))
}

#[test]
fn a_confined_shell_changes_only_its_writable_folder() {
    let inside = tempfile::tempdir().expect("a writable folder");
    let outside = tempfile::tempdir().expect("another folder");
    let other = outside.path().display();
    std::fs::write(outside.path().join("kept"), "kept").expect("seed");

    let allowed = "mkdir a && echo x > a/f && mv a/f g && echo x > /dev/null && cat g && rm g";
    let Some(output) = run(allowed, inside.path(), true) else {
        return;
    };
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"x\n");

    for refused in [
        format!("echo x > '{other}/new'"),
        format!("echo x >> '{other}/kept'"),
        format!("rm -f '{other}/kept'"),
        format!("mkdir '{other}/folder'"),
        format!("echo x > f && mv f '{other}/moved'"),
        // Neither a link nor a shell it starts gets further than the shell itself.
        format!("ln -s '{other}' link && echo x > link/new"),
        format!("bash -c \"bash -c 'echo x > {other}/new'\""),
    ] {
        let output = run(&refused, inside.path(), true).expect("a sandbox");
        assert!(!output.status.success(), "{refused}: {output:?}");
    }
    let left: Vec<_> = std::fs::read_dir(outside.path())
        .expect("the other folder")
        .map(|entry| entry.expect("an entry").file_name())
        .collect();
    assert_eq!(left, ["kept"]);
    assert_eq!(std::fs::read(outside.path().join("kept")).expect("read"), b"kept");
}

#[test]
fn the_network_is_reached_only_when_it_is_allowed() {
    let folder = tempfile::tempdir().expect("a writable folder");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a listener");
    let port = listener.local_addr().expect("its address").port();
    let connect = format!("exec 3<>/dev/tcp/127.0.0.1/{port}");
    let Some(open) = run(&connect, folder.path(), true) else {
        return;
    };
    assert!(open.status.success(), "{open:?}");
    let closed = run(&connect, folder.path(), false).expect("a sandbox");
    assert!(!closed.status.success(), "{closed:?}");
    // The rest of the shell still works.
    let output = run("echo x | cat", folder.path(), false).expect("a sandbox");
    assert_eq!(output.stdout, b"x\n", "{output:?}");
}
