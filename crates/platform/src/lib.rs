//! The platform adapter selected for this build.
//!
//! Core crates call these free functions and never branch on the operating
//! system themselves. `Current` is resolved at compile time (macOS, Windows,
//! and every other Unix target, where Linux handles FreeBSD as well), so no
//! dynamic dispatch is involved anywhere on this path.

use std::fs::File;
use std::io;
use std::path::Path;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Once, OnceLock};
use std::time::Duration;

use horon_agent_platform_api::tls::{self, DeferredVerifier};
use rustls::ClientConfig;

pub use horon_agent_platform_api::resources::PlatformResources;
pub use horon_agent_platform_api::{PlatformAdapter, SleepAssertion, SyncMode};

pub mod fs;
pub mod ipc;
pub mod paths;
pub mod power;
pub mod process;
pub mod signal;
pub mod term;
pub mod watch;

#[cfg(target_os = "macos")]
pub type Current = horon_agent_platform_macos::Adapter;

#[cfg(windows)]
pub type Current = horon_agent_platform_windows::Adapter;

#[cfg(all(unix, not(target_os = "macos")))]
pub type Current = horon_agent_platform_linux::Adapter;

/// Flush `file`'s contents according to `mode`.
pub fn sync_file(file: &File, mode: SyncMode) -> io::Result<()> {
    Current::sync_file(file, mode)
}

/// Flush the contents of the file at `path`, for a caller that holds no handle
/// it wrote through.
///
/// Windows flushes only a handle that may write, so the file is opened that way
/// there. Unix flushes any handle, and a file its owner made read-only stays
/// flushable.
pub fn sync_file_at(path: &Path, mode: SyncMode) -> io::Result<()> {
    let file = std::fs::OpenOptions::new().read(true).write(cfg!(windows)).open(path)?;
    sync_file(&file, mode)
}

/// Flush bytes appended to a file whose creation a [`sync_file`] already
/// confirmed. As durable as `sync_file`, and cheaper on Windows.
///
/// Use `sync_file` for the first flush of a file this process created, renamed
/// or found: only that call confirms the file's name there.
pub fn sync_appended(file: &File, mode: SyncMode) -> io::Result<()> {
    Current::sync_appended(file, mode)
}

/// Flush a directory entry so a file created or renamed inside it survives a
/// crash.
///
/// A path that is not a directory is an error on every platform, before any
/// operating-system call happens. The check follows a symlink, so a home or a
/// session root that is a link to its directory is flushed through the link as
/// it always was. Windows then has nothing left to flush and returns `Ok(())`.
pub fn sync_dir(path: &Path, mode: SyncMode) -> io::Result<()> {
    if !std::fs::metadata(path)?.is_dir() {
        return Err(io::Error::new(io::ErrorKind::NotADirectory, "not a directory"));
    }
    Current::sync_dir(path, mode)
}

/// Whether flushing a directory's entry confirms a file created inside it.
///
/// `true` on Unix, where the flush writes the entry table that names the file,
/// and `false` on Windows, where `sync_dir` flushes nothing and a creation is
/// confirmed only by flushing the file itself.
pub fn directory_sync_is_effective() -> bool {
    Current::directory_sync_is_effective()
}

static TLS_CONFIG_BUILDS: AtomicU64 = AtomicU64::new(0);
static TLS_VERIFIER: LazyLock<Arc<DeferredVerifier>> = LazyLock::new(|| {
    Arc::new(DeferredVerifier::new(tls::provider(), |provider| {
        Current::server_verifier(Vec::new(), provider)
    }))
});
static TLS_CONFIG: LazyLock<Arc<ClientConfig>> = LazyLock::new(|| {
    TLS_CONFIG_BUILDS.fetch_add(1, Ordering::Relaxed);
    Arc::new(tls::client_config(TLS_VERIFIER.clone(), tls::provider()))
});
static TLS_ROOTS_REQUESTED: Once = Once::new();

static SYSTEM_LOCALE: OnceLock<Option<String>> = OnceLock::new();

/// This host's native OS locale tag (for example `"ko-KR"` or `"en-US"`),
/// cached once per process so callers never pay repeated FFI or disk reads.
pub fn system_locale() -> Option<String> {
    SYSTEM_LOCALE.get_or_init(Current::system_locale).clone()
}

/// This host's native IANA timezone identifier (for example `"Asia/Seoul"`),
/// read directly from the operating system without spawning a subprocess.
pub fn system_timezone() -> Option<String> {
    Current::system_timezone()
}

/// The process-wide client TLS configuration.
///
/// The trust set is the bundled webpki roots plus the roots the operating
/// system trusts, the client offers ALPN `h2` then `http/1.1`, and the
/// aws-lc-rs provider is named explicitly. The configuration is built on the
/// first call and every later call returns the same allocation. The trusted
/// roots are loaded once per process, when the first server certificate has to
/// be checked or when [`prepare_tls_roots`] asked for them earlier.
pub fn tls_client_config() -> Arc<ClientConfig> {
    Arc::clone(&TLS_CONFIG)
}

/// Load the trusted roots on a helper thread, for a process that knows it will
/// open an HTTPS connection soon.
///
/// Loading takes milliseconds, which then pass beside the rest of the startup
/// instead of inside the first handshake. Only the first call starts a thread,
/// and a thread that cannot be started leaves the load to that handshake.
pub fn prepare_tls_roots() {
    TLS_ROOTS_REQUESTED.call_once(|| {
        let verifier = TLS_VERIFIER.clone();
        let started = std::thread::Builder::new()
            .name("horon-agent-tls-roots".to_string())
            .spawn(move || drop(verifier.load().map(|_| ())));
        drop(started);
    });
}

/// How many configurations this process has built.
///
/// A process that shares the cached configuration reports `1`; the `tls_probe`
/// example prints this as the evidence that a second client reuses the first
/// build.
pub fn tls_config_builds() -> u64 {
    TLS_CONFIG_BUILDS.load(Ordering::Relaxed)
}

/// Build an adapter configuration that also trusts `extra_roots`.
///
/// Production code uses [`tls_client_config`]. This hook exists for tests: it
/// proves a root the operating system trusts and the bundled webpki roots do
/// not is accepted, without installing that root into the real trust store.
/// The result is not cached, so the process-wide configuration stays untouched.
#[doc(hidden)]
pub fn tls_client_config_with_extra_roots(
    extra_roots: Vec<rustls::pki_types::CertificateDer<'static>>,
) -> Result<Arc<ClientConfig>, rustls::Error> {
    let verifier = Current::server_verifier(extra_roots, tls::provider())?;
    Ok(Arc::new(tls::client_config(verifier, tls::provider())))
}

/// This host's memory, swap, load, battery and disk facts.
///
/// A fact the platform cannot measure is named in
/// [`PlatformResources::unavailable`], so a caller never has to guess whether a
/// `None` means "not measurable here" or "the read failed".
pub fn host_resources(disk_path: Option<&Path>) -> PlatformResources {
    Current::host_resources(disk_path)
}

/// Whether a process with `pid` exists.
pub fn is_process_running(pid: u32) -> bool {
    Current::is_process_running(pid)
}

/// Send `signal` to the detached process group or session led by `pid`.
pub fn signal_detached_process_group(pid: u32, signal: i32) -> io::Result<()> {
    Current::signal_detached_process_group(pid, signal)
}

/// Stop the process group led by `pid`: ask politely, wait up to `grace`, then
/// force it. Returns whether the group is gone.
pub fn terminate_process_group(pid: u32, grace: Duration) -> bool {
    Current::terminate_process_group(pid, grace)
}

/// Stop `pid` itself, for a process that leads no group.
pub fn terminate_process(pid: u32, grace: Duration) -> bool {
    Current::terminate_process(pid, grace)
}

/// Reap a child of the current process without blocking.
pub fn try_reap_child_process(pid: u32) -> io::Result<Option<i32>> {
    Current::try_reap_child_process(pid)
}

/// Wait up to `timeout` to reap a direct child of the current process.
pub fn reap_child_process(pid: u32, timeout: Duration) -> io::Result<Option<i32>> {
    Current::reap_child_process(pid, timeout)
}

/// Direct child process IDs currently parented by this process.
pub fn direct_child_pids() -> Vec<u32> {
    Current::direct_child_pids()
}

/// Reap every already-exited direct child without blocking.
///
/// Call only at process startup before spawning managed `Child` handles.
pub fn reap_any_exited_children() -> Vec<(u32, i32)> {
    Current::reap_any_exited_children()
}

/// Atomically replace the symlink `dst` with one pointing at `src`, using
/// `temp` as the staging name.
pub fn atomic_symlink_swap(src: &Path, dst: &Path, temp: &Path) -> io::Result<()> {
    Current::atomic_symlink_swap(src, dst, temp)
}

/// Spawn a process detached from the current client session.
pub fn spawn_detached(cmd: &mut Command) -> io::Result<Child> {
    Current::spawn_detached(cmd)
}

/// Spawn a fire-and-forget child that must never flash a console window.
pub fn spawn_detached_without_console_window(cmd: &mut Command) -> io::Result<Child> {
    Current::spawn_detached_without_console_window(cmd)
}

/// Spawn `cmd` with a readiness pipe the child inherits where the platform can
/// pass a descriptor.
///
/// Re-exported from [`process`], where the rest of the spawn family lives: the
/// daemon spawn path reads it at the crate root next to `spawn_detached`.
pub use process::spawn_with_ready_pipe;

/// Reap a detached child without blocking the caller.
pub fn reap_detached(child: Child) {
    Current::reap_detached(child);
}

/// Replace the current process with `cmd` (exec on Unix).
///
/// Returns the error when the replacement fails; on Unix success never
/// returns. The log is written out first.
pub fn replace_process(cmd: &mut Command) -> io::Error {
    horon_agent_platform_api::log::flush();
    Current::replace_process(cmd)
}

/// Best-effort increase of the soft `RLIMIT_NOFILE` limit on Unix.
pub fn raise_nofile_limit_best_effort(minimum_soft_limit: u64) {
    Current::raise_nofile_limit_best_effort(minimum_soft_limit);
}

/// Create a symlink (Unix) or copy the file (Windows).
pub fn symlink_or_copy(src: &Path, dst: &Path) -> io::Result<()> {
    Current::symlink_or_copy(src, dst)
}

/// Make a file executable (0o755). A no-op on Windows.
pub fn set_permissions_executable(path: &Path) -> io::Result<()> {
    Current::set_permissions_executable(path)
}

/// Create a directory its owner alone can enter, creating missing parents when
/// `recursive` is set.
///
/// Every level this call creates is private, not just the leaf: a parent made
/// with the process umask would expose the names below it, and a session tree
/// is meant to be closed at every level. An already existing directory is
/// accepted as it is: callers use this to reach a known state, not to detect
/// that a directory is new.
pub fn create_private_dir(path: &Path, recursive: bool) -> io::Result<()> {
    if recursive
        && let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        create_missing_private_levels(parent)?;
    }
    match Current::create_private_dir(path) {
        Ok(()) => set_permissions_private_dir(path),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        other => other,
    }
}

/// Create the deepest missing ancestor of `path`, one private level at a time.
fn create_missing_private_levels(path: &Path) -> io::Result<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if !parent.as_os_str().is_empty() {
                create_missing_private_levels(parent)?;
            }
            match Current::create_private_dir(path) {
                Ok(()) => set_permissions_private_dir(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
                other => other,
            }
        }
        Err(error) => Err(error),
    }
}

/// Restrict an existing directory to its owner, whether or not this process
/// created it.
pub fn set_permissions_private_dir(path: &Path) -> io::Result<()> {
    Current::set_dir_permissions_owner_only(path)
}

/// A sleep-prevention assertion held for as long as the value lives.
///
/// The wrapper keeps the operating-system type behind the adapter while giving
/// core code a plain type with inherent methods.
pub struct PowerAssertion(<Current as PlatformAdapter>::PowerAssertion);

impl PowerAssertion {
    /// Acquire the assertion. `reason` is shown by the operating system.
    pub fn prevent_user_idle_system_sleep(reason: &str) -> Self {
        Self(<Current as PlatformAdapter>::PowerAssertion::prevent_user_idle_system_sleep(reason))
    }

    /// Whether an operating-system assertion is currently held.
    pub fn is_active(&self) -> bool {
        SleepAssertion::is_active(&self.0)
    }

    /// Release the underlying assertion early; dropping the value does the
    /// same.
    pub fn release(&mut self) {
        SleepAssertion::release(&mut self.0);
    }
}

#[cfg(test)]
mod child_reap_tests {
    use super::*;

    #[test]
    fn reap_child_process_returns_none_for_non_child_and_zero_pid() {
        let started = std::time::Instant::now();
        assert_eq!(reap_child_process(0, Duration::from_secs(5)).expect("pid 0"), None);
        assert_eq!(
            reap_child_process(u32::MAX, Duration::from_secs(5)).expect("overflow pid"),
            None
        );
        assert_eq!(
            reap_child_process(std::process::id(), Duration::from_secs(5)).expect("self pid"),
            None
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[test]
    fn reap_child_process_and_direct_child_pids_cover_detached_child() {
        use std::process::Stdio;

        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 30"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = spawn_detached(&mut cmd).expect("spawn detached child");
        let pid = child.id();
        drop(child);

        assert!(
            direct_child_pids().contains(&pid),
            "direct_child_pids must report live detached child {pid}"
        );
        assert!(terminate_process_group(pid, Duration::from_millis(200)));
        let reaped = reap_child_process(pid, Duration::from_secs(2)).expect("reap detached child");
        assert!(reaped.is_some(), "terminated detached child {pid} must be reaped");
        assert_eq!(
            try_reap_child_process(pid).expect("second reap"),
            None,
            "reaped child must not remain a zombie"
        );
        assert!(
            !direct_child_pids().contains(&pid),
            "reaped child {pid} must leave direct_child_pids"
        );
    }

    #[cfg(unix)]
    #[test]
    fn reap_any_exited_children_collects_already_exited_detached_child() {
        use std::process::Stdio;

        let mut cmd = Command::new("sh");
        cmd.args(["-c", "exit 7"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = spawn_detached(&mut cmd).expect("spawn exiting detached child");
        let pid = child.id();
        drop(child);

        // Wait until the process transitions to zombie before sweeping.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while is_process_running(pid) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }

        let reaped = reap_any_exited_children();
        assert!(
            reaped.contains(&(pid, 7)),
            "expected ({pid}, 7) in reaped children, got {reaped:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn try_end_with_this_process_is_none_on_unix() {
        assert!(process::try_end_with_this_process(std::process::id()).is_none());
        assert!(process::try_end_with_this_process(0).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn reap_and_direct_child_pids_are_noops_on_windows() {
        assert!(direct_child_pids().is_empty());
        assert!(reap_any_exited_children().is_empty());
        assert!(process::try_end_with_this_process(0).is_none());
    }
}
