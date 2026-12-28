use super::*;

#[test]
fn desired_nofile_soft_limit_only_raises_when_possible() {
    assert_eq!(desired_nofile_soft_limit(1024, 524_288, 8192), Some(8192));
    assert_eq!(desired_nofile_soft_limit(8192, 524_288, 8192), None);
    assert_eq!(desired_nofile_soft_limit(1024, 4096, 8192), Some(4096));
}

#[test]
fn spawn_detached_creates_new_session() {
    let parent_sid = unsafe { libc::getsid(0) };
    assert!(parent_sid > 0, "the test process should belong to a session");

    // The child must outlive the check: `getsid(pid)` answers only while the
    // process exists. `trap '' HUP` keeps this heredoc-free `sh` alive for the
    // check without making it depend on the terminal it just left.
    let mut cmd = std::process::Command::new("sh");
    cmd.arg("-c")
        .arg("trap '' HUP; sleep 5")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    let mut child = spawn_detached(&mut cmd).expect("spawn detached child");

    // `spawn_detached` calls `setsid()` in the pre-exec hook, so the child is
    // its own session leader: its session id equals its pid, and never the
    // parent's session.
    let child_sid = Instant::now();
    let mut observed = unsafe { libc::getsid(child.id() as libc::pid_t) };
    while observed == -1 && child_sid.elapsed() < Duration::from_secs(1) {
        std::thread::sleep(Duration::from_millis(5));
        observed = unsafe { libc::getsid(child.id() as libc::pid_t) };
    }
    let _ = child.kill();
    // The kill above makes the exit status deliberate; the spawn itself already
    // succeeded, which is what this test asserts.
    let _ = child.wait();

    assert_eq!(
        observed,
        child.id() as i32,
        "detached child should lead its own session"
    );
    assert_ne!(observed, parent_sid, "detached child should not share parent session");
}

#[test]
fn is_process_running_false_for_reaped_pid() {
    // `wait()` reaps the child, so the pid no longer names any process and
    // `kill(pid, 0)` answers ESRCH. The pid is not reused while the
    // assertion runs, because nothing on this host allocates pids that fast.
    let mut child = std::process::Command::new("sh")
        .arg("-c")
        .arg("exit 0")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn a short-lived child");
    let pid = child.id();
    // Ended, and still listed until its parent asks.
    #[cfg(target_os = "linux")]
    {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while is_process_running(pid) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(
            !is_process_running(pid),
            "an ended child must not be reported as running"
        );
    }
    child.wait().expect("reap the child");

    assert!(!is_process_running(pid), "a reaped pid must not be reported as running");
}

#[test]
fn a_pid_no_process_can_have_is_not_running() {
    for pid in [u32::MAX, 1 << 31] {
        assert!(!is_process_running(pid), "{pid} was reported as running");
    }
}

#[test]
fn graceful_stop_reaches_a_live_process_group() {
    // A child in its own session is the shape `request_graceful_stop` and
    // `force_stop_process_group` address: the group id is the leader pid.
    let mut cmd = std::process::Command::new("sh");
    cmd.arg("-c")
        .arg("trap '' TERM; sleep 30")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = spawn_detached(&mut cmd).expect("spawn detached child");
    let pid = child.id();

    assert_eq!(
        request_graceful_stop(pid).expect("SIGTERM reaches the group"),
        StopRequest::Signaled
    );
    // The trap ignores SIGTERM, so the process is still there and the force
    // path has something to end.
    force_stop_process_group(pid).expect("SIGKILL reaches the group");

    let deadline = Instant::now() + Duration::from_secs(5);
    while is_process_running(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.wait();
    assert!(!is_process_running(pid), "a forced stop must leave no process behind");
}

/// The leader ends on the first signal; the member that ignores it used to
/// stay behind with the stop reported as done.
#[test]
fn terminating_a_group_ends_the_member_that_outlives_its_leader() {
    let mut cmd = std::process::Command::new("sh");
    cmd.args(["-c", "(trap '' TERM; echo $$; sleep 30; sleep 30) & wait"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = spawn_detached(&mut cmd).expect("spawn detached child");
    let pid = child.id();
    // Its line proves that the member set its trap.
    let mut stdout = child.stdout.take().expect("piped stdout");
    std::io::Read::read_exact(&mut stdout, &mut [0u8; 1]).expect("the member started");

    assert!(!group_has_ended(pid));
    assert!(terminate_process_group(pid, Duration::from_millis(200)));
    assert!(group_has_ended(pid), "no member may stay behind");
    let _ = child.wait();
}

#[test]
fn ready_pipe_reports_eof_when_the_child_dies_first() {
    use std::io::Read as _;

    let mut cmd = std::process::Command::new("sh");
    cmd.arg("-c").arg("exit 3");
    let mut spawned = spawn_with_ready_pipe(&mut cmd, "HORON_AGENT_TEST_READY_FD").expect("spawn with pipe");
    assert!(spawned.ready.is_some(), "unix hands the child a descriptor");

    let mut ready = spawned.ready.take().expect("read end");
    let mut byte = [0u8; 1];
    assert_eq!(
        ready.read(&mut byte).expect("read readiness"),
        0,
        "child died without signalling"
    );
    let status = spawned.child.wait().expect("reap the child");
    assert_eq!(status.code(), Some(3));
}

#[test]
fn cloexec_pipe_marks_both_ends_close_on_exec() {
    let fds = cloexec_pipe().expect("create a close-on-exec pipe");
    for fd in fds {
        // Safety: the descriptor is open and owned by this call.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert!(flags >= 0, "descriptor {fd} should be open");
        assert_eq!(
            flags & libc::FD_CLOEXEC,
            libc::FD_CLOEXEC,
            "descriptor {fd} must be close-on-exec so a concurrent sibling spawn cannot inherit it"
        );
    }
    // Safety: both descriptors belong to this test and are not used again.
    unsafe {
        libc::close(fds[0]);
        libc::close(fds[1]);
    }
}

#[test]
fn ready_pipe_delivers_the_child_signal() {
    use std::io::Read as _;

    // The child addresses the descriptor through `/dev/fd` rather than
    // through `>&$FD`: `sh` here is `dash` on Debian and Ubuntu, whose
    // `>&N` redirection is a syntax error for any number at or above ten,
    // and the number `pipe` returns depends on how many descriptors this
    // process happens to hold. Production's own consumer parses the number
    // and wraps it, so the number is not part of the contract; sending the
    // byte is.
    let mut cmd = std::process::Command::new("sh");
    cmd.arg("-c")
        .arg("printf %s \"$HORON_AGENT_TEST_READY_FD\"; printf x > /dev/fd/$HORON_AGENT_TEST_READY_FD");
    cmd.stdout(std::process::Stdio::piped());
    let mut spawned = spawn_with_ready_pipe(&mut cmd, "HORON_AGENT_TEST_READY_FD").expect("spawn with pipe");

    let mut ready = spawned.ready.take().expect("read end");
    let mut byte = [0u8; 1];
    assert_eq!(ready.read(&mut byte).expect("read readiness"), 1);
    assert_eq!(&byte, b"x");

    let output = spawned.child.wait_with_output().expect("read the child's report");
    let reported = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let fd: libc::c_int = reported.parse().expect("the child should receive a descriptor number");
    assert!(
        fd > 2,
        "the readiness descriptor must not be a standard stream, got {fd}"
    );
}
