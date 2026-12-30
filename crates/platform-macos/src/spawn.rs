//! Fast detached child spawning on macOS using `posix_spawn`.
//!
//! `std::process::Command::pre_exec` forces Rust off `posix_spawn` onto
//! `fork()` + `exec()`, which duplicates the multi-threaded daemon's page
//! tables on every shell invocation. macOS supports `POSIX_SPAWN_SETSID`,
//! `POSIX_SPAWN_CLOEXEC_DEFAULT`, and `posix_spawn_file_actions_addchdir_np`
//! natively, so piped detached commands start in their own session and process
//! group directly in the kernel without `fork()`.

use std::collections::HashMap;
use std::ffi::{CString, OsStr, OsString};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use tokio::net::unix::pipe::{Receiver, Sender};

/// Async reader for a detached child's stdout or stderr pipe.
pub type PipeReader = Receiver;

/// Async writer for a detached child's stdin pipe.
pub type PipeWriter = Sender;

// <sys/spawn.h> on macOS.
const POSIX_SPAWN_SETSID: libc::c_short = 0x0400;
const POSIX_SPAWN_CLOEXEC_DEFAULT: libc::c_short = 0x4000;

unsafe extern "C" {
    fn posix_spawn_file_actions_addchdir_np(
        file_actions: *mut libc::posix_spawn_file_actions_t,
        path: *const libc::c_char,
    ) -> libc::c_int;
}

/// A child spawned directly in its own session (`setsid`) with piped stdio.
pub struct DetachedPipedChild {
    pid: libc::pid_t,
    reaped: bool,
    exits: crate::signal::ChildExits,
    pub stdin: Option<PipeWriter>,
    pub stdout: Option<PipeReader>,
    pub stderr: Option<PipeReader>,
}

impl DetachedPipedChild {
    /// Operating-system process id (also the session and process-group id).
    pub fn id(&self) -> u32 {
        u32::try_from(self.pid).unwrap_or(0)
    }

    /// Wait until the child exits and reap it.
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        if self.reaped {
            return Err(io::Error::other("detached child already reaped"));
        }
        loop {
            if let Some(status) = try_wait_pid(self.pid)? {
                self.reaped = true;
                return Ok(status);
            }
            if self.exits.is_active() {
                self.exits.next().await;
            } else {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    }
}

impl Drop for DetachedPipedChild {
    fn drop(&mut self) {
        if self.reaped || self.pid <= 0 {
            return;
        }
        let pid = self.pid;
        // SAFETY: `pid` is a child owned by this process and not yet reaped.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
            libc::kill(pid, libc::SIGKILL);
        }
        if matches!(try_wait_pid(pid), Ok(Some(_)) | Err(_)) {
            self.reaped = true;
            return;
        }
        let spawned = std::thread::Builder::new()
            .name(format!("horon-agent-reap-{pid}"))
            .spawn(move || {
                let mut status: libc::c_int = 0;
                loop {
                    // SAFETY: `pid` is an unreaped child of this process.
                    let rc = unsafe { libc::waitpid(pid, &mut status, 0) };
                    if rc >= 0 || io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
                        break;
                    }
                }
            });
        drop(spawned);
    }
}

fn try_wait_pid(pid: libc::pid_t) -> io::Result<Option<ExitStatus>> {
    let mut status: libc::c_int = 0;
    loop {
        // SAFETY: `status` is writable and `pid` is a positive child pid.
        let rc = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if rc == 0 {
            return Ok(None);
        }
        if rc == pid {
            return Ok(Some(ExitStatus::from_raw(status)));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        return Err(error);
    }
}

struct SpawnActions(libc::posix_spawn_file_actions_t);

impl SpawnActions {
    fn new() -> io::Result<Self> {
        let mut raw = std::mem::MaybeUninit::<libc::posix_spawn_file_actions_t>::uninit();
        // SAFETY: `raw` is valid storage for `posix_spawn_file_actions_init`.
        let rc = unsafe { libc::posix_spawn_file_actions_init(raw.as_mut_ptr()) };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }
        // SAFETY: `posix_spawn_file_actions_init` succeeded.
        Ok(Self(unsafe { raw.assume_init() }))
    }

    fn add_dup2(&mut self, fd: RawFd, new_fd: RawFd) -> io::Result<()> {
        // SAFETY: `self.0` is initialized.
        let rc = unsafe { libc::posix_spawn_file_actions_adddup2(&mut self.0, fd, new_fd) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(rc))
        }
    }

    fn add_open_dev_null_read(&mut self, target_fd: RawFd) -> io::Result<()> {
        // SAFETY: static NUL-terminated path and initialized `self.0`.
        let rc = unsafe {
            libc::posix_spawn_file_actions_addopen(&mut self.0, target_fd, c"/dev/null".as_ptr(), libc::O_RDONLY, 0)
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(rc))
        }
    }

    fn add_chdir(&mut self, dir: &CString) -> io::Result<()> {
        // SAFETY: `self.0` is initialized and `dir` is NUL-terminated.
        let rc = unsafe { posix_spawn_file_actions_addchdir_np(&mut self.0, dir.as_ptr()) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(rc))
        }
    }
}

impl Drop for SpawnActions {
    fn drop(&mut self) {
        // SAFETY: `self.0` was initialized by `posix_spawn_file_actions_init`.
        unsafe {
            libc::posix_spawn_file_actions_destroy(&mut self.0);
        }
    }
}

struct SpawnAttr(libc::posix_spawnattr_t);

impl SpawnAttr {
    fn new_detached() -> io::Result<Self> {
        let mut raw = std::mem::MaybeUninit::<libc::posix_spawnattr_t>::uninit();
        // SAFETY: `raw` is valid storage for `posix_spawnattr_init`.
        let rc = unsafe { libc::posix_spawnattr_init(raw.as_mut_ptr()) };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }
        // SAFETY: `posix_spawnattr_init` succeeded.
        let mut attr = Self(unsafe { raw.assume_init() });

        let flags: libc::c_short = POSIX_SPAWN_SETSID
            | POSIX_SPAWN_CLOEXEC_DEFAULT
            | (libc::POSIX_SPAWN_SETSIGMASK as libc::c_short)
            | (libc::POSIX_SPAWN_SETSIGDEF as libc::c_short);
        // SAFETY: `attr.0` is initialized.
        let rc = unsafe { libc::posix_spawnattr_setflags(&mut attr.0, flags) };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }

        let mut empty_mask = std::mem::MaybeUninit::<libc::sigset_t>::zeroed();
        // SAFETY: `empty_mask` is valid `sigset_t` storage.
        unsafe {
            libc::sigemptyset(empty_mask.as_mut_ptr());
        }
        // SAFETY: `empty_mask` was initialized by `sigemptyset`.
        let empty_mask = unsafe { empty_mask.assume_init() };
        let rc = unsafe { libc::posix_spawnattr_setsigmask(&mut attr.0, &empty_mask) };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }

        // Rust ignores SIGPIPE in the parent process; reset it to SIG_DFL for
        // children just as `std::process::Command` does.
        let mut sigdef = empty_mask;
        // SAFETY: `sigdef` is an initialized `sigset_t`.
        unsafe {
            libc::sigaddset(&mut sigdef, libc::SIGPIPE);
        }
        let rc = unsafe { libc::posix_spawnattr_setsigdefault(&mut attr.0, &sigdef) };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }

        Ok(attr)
    }
}

impl Drop for SpawnAttr {
    fn drop(&mut self) {
        // SAFETY: `self.0` was initialized by `posix_spawnattr_init`.
        unsafe {
            libc::posix_spawnattr_destroy(&mut self.0);
        }
    }
}

fn cloexec_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: `fds` is a valid two-element buffer.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both descriptors were freshly created by `pipe`.
    let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    set_cloexec(read_fd.as_raw_fd())?;
    set_cloexec(write_fd.as_raw_fd())?;
    Ok((read_fd, write_fd))
}

fn set_cloexec(fd: RawFd) -> io::Result<()> {
    // SAFETY: `fd` is an open descriptor owned by this process.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    // SAFETY: `fd` is an open descriptor owned by this process.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Move a child-bound pipe end above stdio (0, 1, 2) so `adddup2` actions on
/// stdin/stdout/stderr can never clobber another child pipe end when the parent
/// started with closed standard descriptors.
fn above_stdio(fd: OwnedFd) -> io::Result<OwnedFd> {
    if fd.as_raw_fd() >= 3 {
        return Ok(fd);
    }
    // SAFETY: `fd` is an open descriptor owned by this process.
    let moved = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if moved < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `moved` is a newly duplicated descriptor owned by this process.
    Ok(unsafe { OwnedFd::from_raw_fd(moved) })
}

fn os_str_to_cstring(value: &OsStr) -> io::Result<CString> {
    CString::new(value.as_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "interior NUL byte"))
}

struct CachedProgram {
    path_env: OsString,
    program: OsString,
    resolved: CString,
}

static PROGRAM_CACHE: LazyLock<Mutex<Option<CachedProgram>>> = LazyLock::new(|| Mutex::new(None));

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let Ok(cpath) = os_str_to_cstring(path.as_os_str()) else {
        return false;
    };
    // SAFETY: `cpath` is a valid NUL-terminated path.
    unsafe { libc::access(cpath.as_ptr(), libc::X_OK) == 0 }
}

fn resolve_program(program: &OsStr, path_env: Option<&OsStr>, use_cache: bool) -> io::Result<(CString, bool)> {
    if program.as_bytes().contains(&b'/') {
        return Ok((os_str_to_cstring(program)?, false));
    }
    let effective_path = path_env.unwrap_or_else(|| OsStr::new("/usr/bin:/bin"));
    if use_cache {
        let guard = PROGRAM_CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(cached) = guard.as_ref()
            && cached.path_env == effective_path
            && cached.program == program
        {
            return Ok((cached.resolved.clone(), true));
        }
    }
    for dir in std::env::split_paths(effective_path) {
        let candidate = if dir.as_os_str().is_empty() {
            Path::new(program).to_path_buf()
        } else {
            dir.join(program)
        };
        if is_executable_file(&candidate) {
            let resolved = os_str_to_cstring(candidate.as_os_str())?;
            let mut guard = PROGRAM_CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = Some(CachedProgram {
                path_env: effective_path.to_os_string(),
                program: program.to_os_string(),
                resolved: resolved.clone(),
            });
            return Ok((resolved, false));
        }
    }
    Err(io::Error::from_raw_os_error(libc::ENOENT))
}

fn build_envp(cmd: &Command) -> io::Result<(Vec<CString>, Option<OsString>)> {
    let mut map: HashMap<OsString, OsString> = std::env::vars_os().collect();
    for (key, value) in cmd.get_envs() {
        match value {
            Some(val) => {
                map.insert(key.to_os_string(), val.to_os_string());
            }
            None => {
                map.remove(key);
            }
        }
    }
    let path_env = map.get(OsStr::new("PATH")).cloned();
    let mut entries = Vec::with_capacity(map.len());
    for (key, val) in map {
        let key_bytes = key.as_bytes();
        let val_bytes = val.as_bytes();
        let mut combined = Vec::with_capacity(key_bytes.len() + 1 + val_bytes.len());
        combined.extend_from_slice(key_bytes);
        combined.push(b'=');
        combined.extend_from_slice(val_bytes);
        let cstr =
            CString::new(combined).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "interior NUL in env"))?;
        entries.push(cstr);
    }
    Ok((entries, path_env))
}

/// Spawn `cmd` directly in its own session (`setsid`) with piped stdout/stderr
/// and either piped or `/dev/null` stdin, without calling `fork()`.
///
/// Requires an active Tokio runtime (for `SIGCHLD` watching and async pipes)
/// and assumes `cmd` did not call `env_clear()`. Returns `Ok(None)` when no
/// Tokio runtime is active so the caller can fall back to `Command::spawn()`.
pub fn spawn_detached_piped(cmd: &Command, stdin_piped: bool) -> io::Result<Option<DetachedPipedChild>> {
    if tokio::runtime::Handle::try_current().is_err() {
        return Ok(None);
    }
    // Subscribe to SIGCHLD before spawning so a fast-exiting child cannot slip
    // past the notification window.
    let exits = crate::signal::ChildExits::watch();

    let (stdout_r, stdout_w) = cloexec_pipe()?;
    let (stderr_r, stderr_w) = cloexec_pipe()?;
    let stdout_w = above_stdio(stdout_w)?;
    let stderr_w = above_stdio(stderr_w)?;
    let stdin_pair = if stdin_piped {
        let (r, w) = cloexec_pipe()?;
        Some((above_stdio(r)?, w))
    } else {
        None
    };

    let mut actions = SpawnActions::new()?;
    match &stdin_pair {
        Some((stdin_r, _)) => actions.add_dup2(stdin_r.as_raw_fd(), libc::STDIN_FILENO)?,
        None => actions.add_open_dev_null_read(libc::STDIN_FILENO)?,
    }
    actions.add_dup2(stdout_w.as_raw_fd(), libc::STDOUT_FILENO)?;
    actions.add_dup2(stderr_w.as_raw_fd(), libc::STDERR_FILENO)?;

    let cdir = match cmd.get_current_dir() {
        Some(dir) => {
            let cstr = os_str_to_cstring(dir.as_os_str())?;
            actions.add_chdir(&cstr)?;
            Some(cstr)
        }
        None => None,
    };

    let attr = SpawnAttr::new_detached()?;

    let mut argv: Vec<CString> = Vec::with_capacity(cmd.get_args().len() + 1);
    argv.push(os_str_to_cstring(cmd.get_program())?);
    for arg in cmd.get_args() {
        argv.push(os_str_to_cstring(arg)?);
    }
    let mut argv_ptrs: Vec<*mut libc::c_char> = argv.iter().map(|s| s.as_ptr().cast_mut()).collect();
    argv_ptrs.push(std::ptr::null_mut());

    let (env_entries, path_env) = build_envp(cmd)?;
    let mut envp_ptrs: Vec<*mut libc::c_char> = env_entries.iter().map(|s| s.as_ptr().cast_mut()).collect();
    envp_ptrs.push(std::ptr::null_mut());

    let (mut program_path, mut from_cache) = resolve_program(cmd.get_program(), path_env.as_deref(), true)?;
    let mut pid: libc::pid_t = 0;
    loop {
        // SAFETY: all pointers (`program_path`, `actions`, `attr`, `argv_ptrs`,
        // `envp_ptrs`) remain valid and NUL-terminated for the call duration.
        let rc = unsafe {
            libc::posix_spawn(
                &mut pid,
                program_path.as_ptr(),
                &actions.0,
                &attr.0,
                argv_ptrs.as_ptr(),
                envp_ptrs.as_ptr(),
            )
        };
        if rc == 0 {
            break;
        }
        if from_cache && (rc == libc::ENOENT || rc == libc::EACCES) {
            let mut guard = PROGRAM_CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = None;
            drop(guard);
            let (fresh, _) = resolve_program(cmd.get_program(), path_env.as_deref(), false)?;
            program_path = fresh;
            from_cache = false;
            continue;
        }
        drop(cdir);
        return Err(io::Error::from_raw_os_error(rc));
    }
    drop(cdir);

    // Close the child ends in the parent immediately so EOF propagates cleanly.
    drop(stdout_w);
    drop(stderr_w);
    let stdin = match stdin_pair {
        Some((stdin_r, stdin_w)) => {
            drop(stdin_r);
            set_nonblocking(stdin_w.as_raw_fd())?;
            Some(Sender::from_owned_fd(stdin_w)?)
        }
        None => None,
    };

    set_nonblocking(stdout_r.as_raw_fd())?;
    set_nonblocking(stderr_r.as_raw_fd())?;
    let stdout = Receiver::from_owned_fd(stdout_r)?;
    let stderr = Receiver::from_owned_fd(stderr_r)?;

    Ok(Some(DetachedPipedChild {
        pid,
        reaped: false,
        exits,
        stdin,
        stdout: Some(stdout),
        stderr: Some(stderr),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn spawn_detached_piped_captures_stdout_stderr_and_exit_code() {
        let mut cmd = Command::new("bash");
        cmd.arg("-c").arg("echo hello-out; echo hello-err >&2; exit 7");
        let mut child = spawn_detached_piped(&cmd, false)
            .expect("posix_spawn")
            .expect("macos uses detached posix_spawn");

        let mut stdout = String::new();
        let mut stderr = String::new();
        child
            .stdout
            .take()
            .expect("stdout")
            .read_to_string(&mut stdout)
            .await
            .expect("read stdout");
        child
            .stderr
            .take()
            .expect("stderr")
            .read_to_string(&mut stderr)
            .await
            .expect("read stderr");
        let status = child.wait().await.expect("wait");
        assert_eq!(status.code(), Some(7));
        assert_eq!(stdout.trim(), "hello-out");
        assert_eq!(stderr.trim(), "hello-err");
    }

    #[tokio::test]
    async fn spawn_detached_piped_runs_in_own_session_with_cwd_and_env() {
        let dir = tempfile::tempdir().expect("tempdir");
        let expected_dir = std::fs::canonicalize(dir.path()).expect("canonical tempdir");
        let mut cmd = Command::new("bash");
        cmd.arg("-c")
            .arg(
                "printf '%s|%s|%s' \"$(pwd -P)\" \"${HORON_SPAWN_TEST:-missing}\" \"$(ps -o pgid= -p $$ | tr -d ' ')\"",
            )
            .current_dir(dir.path())
            .env("HORON_SPAWN_TEST", "ok-42");

        let mut child = spawn_detached_piped(&cmd, false)
            .expect("posix_spawn")
            .expect("macos uses detached posix_spawn");
        let pid = child.id();
        assert!(pid > 0);
        let mut stdout = String::new();
        child
            .stdout
            .take()
            .expect("stdout")
            .read_to_string(&mut stdout)
            .await
            .expect("read stdout");
        let status = child.wait().await.expect("wait");
        assert!(status.success(), "status={status:?}");
        let parts: Vec<&str> = stdout.split('|').collect();
        assert_eq!(parts.len(), 3, "stdout={stdout:?}");
        assert_eq!(Path::new(parts[0]), expected_dir.as_path());
        assert_eq!(parts[1], "ok-42");
        assert_eq!(parts[2], pid.to_string(), "child must lead its own process group");
    }

    #[tokio::test]
    async fn spawn_detached_piped_pipes_stdin_when_requested() {
        let cmd = Command::new("cat");
        let mut child = spawn_detached_piped(&cmd, true)
            .expect("posix_spawn")
            .expect("macos uses detached posix_spawn");
        let mut stdin = child.stdin.take().expect("stdin");
        stdin.write_all(b"piped-input\n").await.expect("write stdin");
        stdin.shutdown().await.expect("shutdown stdin");
        drop(stdin);

        let mut stdout = String::new();
        child
            .stdout
            .take()
            .expect("stdout")
            .read_to_string(&mut stdout)
            .await
            .expect("read stdout");
        let status = child.wait().await.expect("wait");
        assert!(status.success());
        assert_eq!(stdout, "piped-input\n");
    }
}
