//! Windows platform adapter: durable file sync and the system certificate
//! verifier for TLS.
//!
//! The crate is compiled as an empty library on other targets so a
//! `--workspace` build never has to compile Windows-only syscalls; only
//! `horon-agent-platform` selects it, and only on Windows.
#![cfg(windows)]

mod fs;
pub mod ipc;
mod locale;
pub mod package_child;
mod power;
mod process_usage;
mod resources;
pub mod signal;
pub mod spawn;
pub mod term;
mod timezone;
mod tls;
pub mod watch;

pub use power::PowerGuard;

use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::time::Duration;

use horon_agent_platform_api::{
    FileIds, FileStamp, PlatformAdapter, PlatformResources, ProcessMemoryFacts, ReadyChild, SleepAssertion, StdinState,
    StopRequest, SyncMode,
};
use rustls::client::danger::ServerCertVerifier;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::CertificateDer;

/// Windows implementation of [`PlatformAdapter`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Adapter;

impl PlatformAdapter for Adapter {
    type PowerAssertion = PowerAssertion;
    type Inhibitor = PowerGuard;

    fn sync_file(file: &File, _mode: SyncMode) -> io::Result<()> {
        // `sync_all` is FlushFileBuffers, which also confirms a creation or a
        // rename; no cheaper call does, so both modes match.
        file.sync_all()
    }

    fn sync_appended(file: &File, _mode: SyncMode) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Wdk::Storage::FileSystem::NtFlushBuffersFileEx;
        use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

        // Writes the data and the metadata needed to read it back, then
        // empties the device's cache; it skips the file's timestamps and the
        // rest of the volume's metadata.
        const FLUSH_FLAGS_FILE_DATA_SYNC_ONLY: u32 = 4;
        // SAFETY: the handle is open for the whole call, `status` is a valid
        // out pointer of the type the call writes, and the two parameter
        // arguments must be null and zero.
        let result = unsafe {
            let mut status: IO_STATUS_BLOCK = std::mem::zeroed();
            NtFlushBuffersFileEx(
                file.as_raw_handle(),
                FLUSH_FLAGS_FILE_DATA_SYNC_ONLY,
                std::ptr::null(),
                0,
                &mut status,
            )
        };
        if result >= 0 {
            return Ok(());
        }
        // Only NTFS takes the flag. Any other volume gets the full flush, which
        // also reports the error when the write itself is what failed.
        file.sync_all()
    }

    fn sync_dir(_path: &Path, _mode: SyncMode) -> io::Result<()> {
        // A directory cannot be opened for FlushFileBuffers without backup
        // semantics and NTFS journals its entries itself, so the durability
        // boundary is the file's own flush. The caller keeps the check that the
        // path is really a directory.
        Ok(())
    }

    fn directory_sync_is_effective() -> bool {
        // `sync_dir` above flushes nothing here, so a creation is only
        // confirmed by flushing the file itself.
        false
    }

    fn server_verifier(
        extra_roots: Vec<CertificateDer<'static>>,
        provider: Arc<CryptoProvider>,
    ) -> Result<Arc<dyn ServerCertVerifier>, rustls::Error> {
        tls::server_verifier(extra_roots, provider)
    }

    fn is_process_running(pid: u32) -> bool {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut exit_code = 0u32;
            let ok = GetExitCodeProcess(handle, &mut exit_code);
            CloseHandle(handle);
            ok != 0 && exit_code == STILL_ACTIVE as u32
        }
    }

    fn signal_detached_process_group(pid: u32, _signal: i32) -> io::Result<()> {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            CREATE_NO_WINDOW, OpenProcess, PROCESS_TERMINATE, TerminateProcess,
        };

        // Detached commands commonly run through cmd.exe or PowerShell. Killing
        // only that shell leaves compilers, test runners, and other descendants
        // alive. taskkill's /T flag walks the Windows process tree. Keep the
        // direct Win32 termination below as a fallback if taskkill is missing or
        // the tree operation fails.
        let tree_status = std::process::Command::new("taskkill.exe")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
        if tree_status.is_ok_and(|status| status.success()) {
            return Ok(());
        }
        // taskkill can report failure when a descendant exits while it walks the
        // tree, even though it successfully terminated the leader and remaining
        // descendants. Avoid turning that benign race into a misleading access
        // denied error from the direct-handle fallback.
        for _ in 0..20 {
            if !Self::is_process_running(pid) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        unsafe {
            let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let ok = TerminateProcess(handle, 1);
            CloseHandle(handle);
            if ok == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }
    }

    fn terminate_process_group(pid: u32, _grace: Duration) -> bool {
        // Windows has no catchable termination signal, so the tree-termination
        // path runs immediately.
        if !Self::is_process_running(pid) {
            return true;
        }
        drop(Self::signal_detached_process_group(pid, 0));
        !Self::is_process_running(pid)
    }

    fn terminate_process(pid: u32, grace: Duration) -> bool {
        // A Windows process owns no group to fall back from, and the tree kill
        // above is the only termination this platform offers, so the single
        // process form is the same call.
        Self::terminate_process_group(pid, grace)
    }

    fn try_reap_child_process(_pid: u32) -> io::Result<Option<i32>> {
        // Windows has no zombie state: closing the process handle is enough.
        Ok(None)
    }

    fn reap_child_process(_pid: u32, _timeout: Duration) -> io::Result<Option<i32>> {
        // Windows has no zombie state: closing the process handle is enough.
        Ok(None)
    }

    fn direct_child_pids() -> Vec<u32> {
        // Windows does not replace a process image via `exec`, so a fresh
        // process never inherits unreaped direct children from a prior image.
        Vec::new()
    }

    fn reap_any_exited_children() -> Vec<(u32, i32)> {
        Vec::new()
    }

    fn atomic_symlink_swap(src: &Path, dst: &Path, temp: &Path) -> io::Result<()> {
        // Hard-linking to the immutable version binary on the same NTFS volume
        // avoids copying ~100 MB executables and triggering extra Defender scans
        // while keeping callers' byte-identical view. Cross-volume targets fall
        // back to copying.
        drop(std::fs::remove_file(temp));
        if std::fs::hard_link(src, temp).is_err() {
            std::fs::copy(src, temp)?;
        }
        drop(std::fs::remove_file(dst));
        if let Err(error) = std::fs::rename(temp, dst) {
            drop(std::fs::remove_file(temp));
            return Err(error);
        }
        Ok(())
    }

    fn spawn_detached(cmd: &mut Command) -> io::Result<Child> {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS};

        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS);
        cmd.spawn()
    }

    fn spawn_detached_without_console_window(cmd: &mut Command) -> io::Result<Child> {
        // Why not `spawn_detached`: `DETACHED_PROCESS` leaves the child with no
        // console at all, so the first console-subsystem grandchild it starts -
        // a `curl.exe` inside a hook script, say - allocates a brand new console
        // for itself, which Windows Terminal surfaces as a tab.
        // `CREATE_NO_WINDOW` instead gives the child a console that has no
        // window, and descendants inherit it, so the whole subtree stays
        // invisible. The two flags cannot be combined: `CREATE_NO_WINDOW` is
        // documented as ignored when `DETACHED_PROCESS` is also specified.
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};

        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        cmd.spawn()
    }

    fn reap_detached(child: Child) {
        // Closing the process handle is sufficient on Windows. Unlike Unix,
        // the child does not need to be waited on to avoid a zombie process.
        drop(child);
    }

    fn replace_process(cmd: &mut Command) -> io::Error {
        match spawn_replacement_process(cmd) {
            Ok(_child) => std::process::exit(0),
            Err(e) => e,
        }
    }

    fn raise_nofile_limit_best_effort(_minimum_soft_limit: u64) {
        // `RLIMIT_NOFILE` does not exist on Windows.
    }

    fn symlink_or_copy(src: &Path, dst: &Path) -> io::Result<()> {
        if src.is_dir() {
            std::os::windows::fs::symlink_dir(src, dst).or_else(|_| copy_dir_recursive(src, dst))
        } else {
            std::os::windows::fs::symlink_file(src, dst).or_else(|_| std::fs::copy(src, dst).map(|_| ()))
        }
    }

    fn set_permissions_executable(_path: &Path) -> io::Result<()> {
        // Executability is determined by the file extension on Windows.
        Ok(())
    }

    fn set_file_permissions_owner_only(path: &Path) -> io::Result<()> {
        fs::set_file_permissions_owner_only(path)
    }

    fn set_dir_permissions_owner_only(path: &Path) -> io::Result<()> {
        fs::set_dir_permissions_owner_only(path)
    }

    fn harden_credential_file_permissions(path: &Path) {
        fs::harden_credential_file_permissions(path);
    }

    fn harden_credential_dir_permissions(path: &Path) {
        fs::harden_credential_dir_permissions(path);
    }

    fn harden_dir_permissions(path: &Path) {
        fs::harden_dir_permissions(path);
    }

    fn is_private_dir(metadata: &Metadata) -> bool {
        fs::is_private_dir(metadata)
    }

    fn is_private_dir_owned_by(metadata: &Metadata, owner: &Metadata) -> bool {
        fs::is_private_dir_owned_by(metadata, owner)
    }

    fn is_private_file(metadata: &Metadata) -> bool {
        fs::is_private_file(metadata)
    }

    fn is_executable(path: &Path) -> bool {
        fs::is_executable(path)
    }

    fn no_follow_open_options() -> OpenOptions {
        fs::no_follow_open_options()
    }

    fn request_owner_only_mode(options: &mut OpenOptions) {
        fs::request_owner_only_mode(options);
    }

    fn create_private_dir(path: &Path) -> io::Result<()> {
        fs::create_private_dir(path)
    }

    fn verify_private_file(path: &Path, file: &File) -> io::Result<()> {
        fs::verify_private_file(path, file)
    }

    fn file_stamp(metadata: &Metadata) -> FileStamp {
        fs::file_stamp(metadata)
    }

    fn file_ids(metadata: &Metadata) -> FileIds {
        fs::file_ids(metadata)
    }

    fn mtime_ns(metadata: &Metadata) -> i128 {
        fs::mtime_ns(metadata)
    }

    fn rotate_backup(primary: &Path, backup: &Path) -> io::Result<()> {
        fs::rotate_backup(primary, backup)
    }

    fn sync_parent_directory(path: &Path) -> io::Result<()> {
        fs::sync_parent_directory(path)
    }

    fn isolate_process_group(_command: &mut Command) {
        // Windows has no process groups. `package_child` covers that ground with
        // a dedicated Job Object for a package child; an ordinary command is not
        // put in a job here, so nothing else changes its lifetime.
    }

    fn fd_diagnostic_snapshot() -> String {
        // There is no `/proc` to read another process's descriptor table from.
        format!("pid={} fd snapshot unsupported on this platform", std::process::id())
    }

    fn stdin_state(pid: u32) -> StdinState {
        term::stdin_state(pid)
    }

    fn process_tree_stdin_state(pid: u32) -> StdinState {
        term::process_tree_stdin_state(pid)
    }

    fn direct_children(pid: u32) -> Vec<u32> {
        term::direct_children(pid)
    }

    fn user_discriminator() -> String {
        let raw = std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_else(|_| "user".to_string());
        let sanitized: String = raw
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
            .take(64)
            .collect();
        if sanitized.is_empty() {
            "user".to_string()
        } else {
            sanitized
        }
    }

    fn user_runtime_dir() -> Option<PathBuf> {
        // The shared temporary directory is already per-user on Windows.
        None
    }

    fn host_resources(disk_path: Option<&Path>) -> PlatformResources {
        resources::host_resources(disk_path)
    }

    fn home_dir() -> Option<PathBuf> {
        std::env::home_dir()
    }

    fn user_config_home() -> Option<PathBuf> {
        // Roaming application data, or the same place under the profile when
        // the environment variable is missing.
        std::env::var_os("APPDATA")
            .filter(|folder| !folder.is_empty())
            .map(PathBuf::from)
            .or_else(|| Self::home_dir().map(|home| home.join("AppData/Roaming")))
    }

    fn managed_config_dir() -> PathBuf {
        // Anyone may create a folder in `ProgramData`, and `%ProgramFiles%` is
        // the process's own to change.
        fs::system_drive().join("Program Files").join("Horon")
    }

    fn system_locale() -> Option<String> {
        locale::system_locale()
    }

    fn system_timezone() -> Option<String> {
        timezone::system_timezone()
    }

    fn atomic_replace(from: &Path, to: &Path) -> io::Result<()> {
        fs::atomic_replace(from, to)
    }

    fn symlink_file(src: &Path, dst: &Path) -> io::Result<()> {
        fs::symlink_file(src, dst)
    }

    fn terminate_child(child: &mut Child) {
        // `Child::kill` is `TerminateProcess`, and Windows has no zombie state,
        // so the child is gone as soon as it is terminated and waited on.
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        drop(child.kill());
        drop(child.wait());
    }

    fn describe_file_kind(metadata: &Metadata) -> &'static str {
        if metadata.is_dir() {
            "directory"
        } else {
            // Windows exposes no sockets, FIFOs or device nodes through the
            // metadata surface.
            "non-regular file"
        }
    }

    fn harden_credential_open(_options: &mut OpenOptions, path: &Path) -> io::Result<()> {
        // There is no `O_NOFOLLOW` here, so refuse a symlink at the leaf before
        // the open instead: following it would leave the private tree.
        if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "a credential file must not be a symlink",
            ));
        }
        Ok(())
    }

    fn set_permissions_owner_only_file(_file: &File) -> io::Result<()> {
        // Access comes from the inherited ACL, which the caller sets by path.
        Ok(())
    }

    fn verify_private_file_metadata(metadata: &Metadata) -> io::Result<()> {
        if metadata.is_file() {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "a credential file must be a regular file",
            ))
        }
    }

    fn verify_private_dir_metadata(metadata: &Metadata) -> io::Result<()> {
        if metadata.is_dir() {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "a credential directory must be a directory",
            ))
        }
    }

    fn clone_tree(_src: &Path, _dst: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this platform has no copy-on-write directory clone",
        ))
    }

    fn hide_console_window(cmd: &mut Command) {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

        // The flag is inherited, so a script that shells out stays invisible
        // too.
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    fn shell_command(command: &str, _temp_dir: Option<&Path>) -> Command {
        use std::os::windows::process::CommandExt;

        let mut cmd = Command::new(windows_comspec());
        cmd.args(["/D", "/S", "/C"]);
        // `arg` re-escapes the string for CommandLineToArgvW, which rewrites the
        // quotes a command such as `gh issue create --title "a b"` relies on;
        // `raw_arg` passes the single `/C` argument exactly as written.
        cmd.raw_arg(format!("\"{command}\""));
        cmd
    }

    fn shell_command_escaped(command: &str, _temp_dir: Option<&Path>) -> Command {
        let mut cmd = Command::new(windows_comspec());
        cmd.args(["/D", "/S", "/C"]).arg(command);
        cmd
    }

    fn confine(_command: Command, _limits: &horon_agent_platform_api::Confinement) -> io::Result<Command> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows has no sandbox Horon can use",
        ))
    }

    fn process_working_dirs() -> Vec<PathBuf> {
        // No process table lists working directories without extra privileges.
        Vec::new()
    }

    fn process_memory_facts() -> ProcessMemoryFacts {
        process_usage::own_memory_facts()
    }

    fn process_tree_usage(roots: &[u32]) -> Vec<Option<horon_agent_platform_api::ProcessTreeUsage>> {
        process_usage::process_tree_usage(roots)
    }

    fn machine_capacity() -> horon_agent_platform_api::MachineCapacity {
        process_usage::machine_capacity()
    }

    fn set_process_name(_name: &str) {
        // The process name comes from the executable image.
    }

    fn browser_launcher_state() -> Option<bool> {
        // `start` ships with the operating system.
        Some(true)
    }

    fn is_container() -> bool {
        false
    }

    fn kill_process_group(_pid: u32) {
        // There is no group-wide signal; the caller terminates the child.
    }

    fn configure_system_allocator(_use_system_allocator: bool) {
        // The allocator knobs this tunes are glibc's; Windows' heap has its own
        // defaults and no equivalent switch.
    }

    fn release_free_heap() -> bool {
        use windows_sys::Win32::System::Memory::{
            GetProcessHeap, HeapCompact, HeapOptimizeResources, HeapSetInformation,
        };
        use windows_sys::Win32::System::SystemServices::{
            HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, HEAP_OPTIMIZE_RESOURCES_INFORMATION,
        };

        let request = HEAP_OPTIMIZE_RESOURCES_INFORMATION {
            Version: HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION,
            Flags: 0,
        };
        // SAFETY: a null heap means every heap of the process, and `request`
        // outlives the call with the size that is passed. The second call takes
        // the process heap's own lock; it exists as long as the process does.
        unsafe {
            // First empty the caches of small freed blocks, then decommit the
            // larger blocks that this joins together.
            HeapSetInformation(
                std::ptr::null_mut(),
                HeapOptimizeResources,
                std::ptr::from_ref(&request).cast(),
                std::mem::size_of_val(&request),
            );
            HeapCompact(GetProcessHeap(), 0);
        }
        true
    }

    fn main_thread_stack_size() -> Option<usize> {
        // Windows executables default to a much smaller main-thread stack than
        // the Unix environments where most development happens. The CLI and
        // provider setup can exceed that reserve before Tokio takes over,
        // producing an unrecoverable STATUS_STACK_OVERFLOW, so the entry point
        // runs on a deliberately sized thread instead.
        Some(8 * 1024 * 1024)
    }

    fn bind_process_lifetime_to_parent() -> bool {
        // A job object can tie the host to its parent, but none is created for
        // the host: a silently armed kill-on-close would change how a detached
        // daemon outlives its client. The package child's own job is created in
        // `package_child`, where the caller owns its lifetime.
        false
    }

    fn end_with_this_process(pid: u32) -> io::Result<Box<dyn Send + Sync>> {
        Ok(Box::new(package_child::own_running(pid)?))
    }

    fn request_graceful_stop(pid: u32) -> io::Result<StopRequest> {
        // There is no catchable termination signal; the tree is terminated at
        // once, so there is nothing left for an escalation step.
        Self::signal_detached_process_group(pid, 0)?;
        Ok(StopRequest::Terminated)
    }

    fn force_stop_process_group(pid: u32) -> io::Result<()> {
        Self::signal_detached_process_group(pid, 0)
    }

    fn spawn_with_ready_pipe(cmd: &mut Command, _ready_env_var: &str) -> io::Result<ReadyChild> {
        // A descriptor cannot be handed to a child through CreateProcess, so
        // the caller polls the child's own effect instead of waiting for a
        // readiness byte.
        Ok(ReadyChild {
            child: spawn_without_leaking_std_handles(cmd)?,
            ready: None,
        })
    }

    fn signal_name(signal: i32) -> String {
        signal::signal_name(signal)
    }

    fn signal_crash_reason(signal: i32) -> String {
        signal::signal_crash_reason(signal)
    }

    fn spawn_termination_signal_watchers<F>(on_signal: F)
    where
        F: Fn(i32) + Send + Sync + 'static,
    {
        signal::spawn_termination_signal_watchers(on_signal);
    }
}

fn spawn_replacement_process(cmd: &mut Command) -> io::Result<Child> {
    cmd.spawn()
}

/// Spawn a long-lived daemon without handing it this process's own stdout and
/// stderr handles.
///
/// `CreateProcess` duplicates every *inheritable* handle of the caller into the
/// child, and the standard handles of a process behind a pipe or a command
/// substitution are inheritable by design. A daemon spawned that way therefore
/// kept the caller's stdout open for its whole life, so `horon | tool` and
/// `out=$(horon ...)` saw no end of output until the daemon idled out (five
/// minutes): on the Windows ConPTY smoke a piped launcher that had finished in
/// one second still held the harness reading for five (#432).
///
/// Callers of this function set the child's own stdio explicitly (a null stdout
/// and a piped stderr), so clearing the inherit flag on this process's handles
/// for the duration of the spawn changes nothing the child receives, and the
/// flags are restored immediately. Stdin is left alone: the child inherits it,
/// so it must stay inheritable.
fn spawn_without_leaking_std_handles(cmd: &mut Command) -> io::Result<Child> {
    use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE};

    /// Clears the inherit flag on one standard handle and puts it back on drop.
    struct InheritGuard {
        handle: windows_sys::Win32::Foundation::HANDLE,
        cleared: bool,
    }

    impl InheritGuard {
        fn clear(std_id: u32) -> Self {
            let handle = unsafe { GetStdHandle(std_id) };
            let mut flags = 0u32;
            // SAFETY: `handle` is this process's standard handle (or null when
            // the process has none); both calls only read and set that handle's
            // flags and are no-ops compiler-side. A failed query leaves the
            // handle untouched.
            let cleared = unsafe {
                !handle.is_null()
                    && windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE != handle
                    && GetHandleInformation(handle, &mut flags) != 0
                    && (flags & HANDLE_FLAG_INHERIT) != 0
                    && SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) != 0
            };
            Self { handle, cleared }
        }
    }

    impl Drop for InheritGuard {
        fn drop(&mut self) {
            if self.cleared {
                // SAFETY: the handle stayed this process's standard handle for
                // the duration of the spawn, and restoring the flag it had is
                // the inverse of the change made in `clear`.
                unsafe {
                    SetHandleInformation(self.handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT);
                }
            }
        }
    }

    let _stdout = InheritGuard::clear(STD_OUTPUT_HANDLE);
    let _stderr = InheritGuard::clear(STD_ERROR_HANDLE);
    cmd.spawn()
}

fn windows_comspec() -> std::ffi::OsString {
    std::env::var_os("COMSPEC")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| std::ffi::OsString::from("cmd.exe"))
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if src_path.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else {
            std::fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

/// Inert sleep-prevention assertion: only macOS can keep the machine awake.
pub struct PowerAssertion;

impl SleepAssertion for PowerAssertion {
    fn prevent_user_idle_system_sleep(_reason: &str) -> Self {
        Self
    }

    fn is_active(&self) -> bool {
        false
    }

    fn release(&mut self) {}
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::path::PathBuf;

    use super::*;

    /// Write `contents` into a fresh temporary directory, sync it, and return
    /// the directory guard (which keeps the file alive) with its path.
    fn synced_file(contents: &[u8], mode: SyncMode) -> (tempfile::TempDir, PathBuf) {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("payload.txt");
        let mut file = File::create(&path).expect("create file");
        file.write_all(contents).expect("write bytes");
        file.flush().expect("flush bytes");
        Adapter::sync_file(&file, mode).expect("sync file");
        drop(file);
        (directory, path)
    }

    fn read_back(path: &std::path::Path) -> String {
        let mut contents = String::new();
        File::open(path)
            .expect("reopen")
            .read_to_string(&mut contents)
            .expect("read back");
        contents
    }

    #[test]
    fn sync_file_full_then_reopen_reads_bytes() {
        let (_directory, path) = synced_file(b"durable full mode\r\n", SyncMode::Full);
        assert_eq!(read_back(&path), "durable full mode\r\n");
    }

    #[test]
    fn sync_file_fast_then_reopen_reads_bytes() {
        let (_directory, path) = synced_file(b"durable fast mode\r\n", SyncMode::Fast);
        assert_eq!(read_back(&path), "durable fast mode\r\n");
    }

    #[test]
    fn sync_appended_flushes_a_file_opened_for_append_only() {
        let (_directory, path) = synced_file(b"first\r\n", SyncMode::Full);
        let mut log = OpenOptions::new().append(true).open(&path).expect("open for append");
        log.write_all(b"second\r\n").expect("append bytes");
        Adapter::sync_appended(&log, SyncMode::Full).expect("flush the append");
        assert_eq!(read_back(&path), "first\r\nsecond\r\n");
    }

    #[test]
    fn sync_dir_is_a_no_op_on_a_directory() {
        let directory = tempfile::tempdir().expect("temporary directory");
        Adapter::sync_dir(directory.path(), SyncMode::Full).expect("directory sync");
        Adapter::sync_dir(directory.path(), SyncMode::Fast).expect("directory sync");
    }

    #[test]
    fn directory_sync_is_not_effective_on_windows() {
        // `sync_dir` flushes nothing here, so only the file's own flush can
        // confirm a creation.
        assert!(!Adapter::directory_sync_is_effective());
    }

    #[test]
    fn is_process_running_reports_exited_children_as_stopped() {
        use std::process::{Command, Stdio};
        use std::time::Duration;

        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/C", "ping -n 3 127.0.0.1 >NUL"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let mut child = cmd.spawn().expect("spawn child");
        let pid = child.id();
        assert!(Adapter::is_process_running(pid), "child should initially be running");

        let status = child.wait().expect("wait for child");
        assert!(status.success(), "child should exit successfully");
        std::thread::sleep(Duration::from_millis(100));

        assert!(
            !Adapter::is_process_running(pid),
            "exited child should not be reported as running"
        );
    }

    #[test]
    fn signal_detached_process_group_terminates_descendant_tree() {
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        let temp = tempfile::tempdir().expect("temp dir");
        let ready_path = temp.path().join("child-ready.txt");
        let survived_path = temp.path().join("child-survived.txt");
        let child_script_path = temp.path().join("child.cmd");
        let parent_script_path = temp.path().join("parent.cmd");
        let child_script = concat!(
            "@echo off\r\n",
            "echo ready>\"%~dp0child-ready.txt\"\r\n",
            "ping -n 6 127.0.0.1 >NUL\r\n",
            "echo survived>\"%~dp0child-survived.txt\"\r\n"
        );
        let parent_script = concat!(
            "@echo off\r\n",
            "start \"\" /B cmd.exe /D /C \"\"%~dp0child.cmd\"\"\r\n",
            "ping -n 30 127.0.0.1 >NUL\r\n"
        );
        std::fs::write(&child_script_path, child_script).expect("write child command script");
        std::fs::write(&parent_script_path, parent_script).expect("write parent command script");
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/D", "/C"])
            .arg(&parent_script_path)
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let mut parent = Adapter::spawn_detached(&mut cmd).expect("spawn detached process tree");
        let parent_pid = parent.id();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready_path.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(ready_path.exists(), "descendant should report ready");
        assert!(Adapter::is_process_running(parent_pid));

        Adapter::signal_detached_process_group(parent_pid, 0).expect("terminate process tree");
        let deadline = Instant::now() + Duration::from_secs(10);
        while Adapter::is_process_running(parent_pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = parent.wait();

        assert!(!Adapter::is_process_running(parent_pid), "parent should stop");
        std::thread::sleep(Duration::from_secs(6));
        assert!(
            !survived_path.exists(),
            "descendant should not survive termination of the detached process tree"
        );
    }

    #[test]
    fn spawn_replacement_process_returns_without_waiting_for_child_exit() {
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/C", "ping -n 4 127.0.0.1 >NUL"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let start = Instant::now();
        let mut child = spawn_replacement_process(&mut cmd).expect("spawn replacement process should succeed");
        let elapsed = start.elapsed();

        assert!(
            elapsed < Duration::from_secs(1),
            "replacement spawn should not block, took {:?}",
            elapsed
        );
        assert!(
            child.try_wait().expect("poll child status").is_none(),
            "replacement child should still be running immediately after spawn"
        );

        child.kill().ok();
        let _ = child.wait();
    }

    #[test]
    fn atomic_symlink_swap_replaces_target_without_mutating_previous_source() {
        let dir = tempfile::tempdir().expect("temp dir");
        let v1 = dir.path().join("v1.exe");
        let v2 = dir.path().join("v2.exe");
        let dst = dir.path().join("horon-agent.exe");
        let temp = dir.path().join(".horon-agent-swap.tmp");
        std::fs::write(&v1, b"version-one").expect("write v1");
        std::fs::write(&v2, b"version-two").expect("write v2");

        Adapter::atomic_symlink_swap(&v1, &dst, &temp).expect("first swap");
        assert_eq!(std::fs::read(&dst).expect("read dst v1"), b"version-one");
        assert!(!temp.exists());

        Adapter::atomic_symlink_swap(&v2, &dst, &temp).expect("second swap");
        assert_eq!(std::fs::read(&dst).expect("read dst v2"), b"version-two");
        assert_eq!(std::fs::read(&v1).expect("v1 preserved"), b"version-one");
        assert!(!temp.exists());
    }
}
