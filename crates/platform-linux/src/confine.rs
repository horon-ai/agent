//! Confinement of a child process without any privilege.
//!
//! Landlock limits which folders the child can change, and a seccomp filter
//! takes away the sockets that leave the machine. Both are applied between
//! `fork` and `exec`, so this process keeps its own rights, and the child and
//! everything it starts can never shed them.

use std::io;
use std::process::Command;

use horon_agent_platform_api::Confinement;

/// No other Unix this crate serves has an unprivileged equivalent.
#[cfg(not(target_os = "linux"))]
pub(crate) fn confine(_command: Command, _limits: &Confinement) -> io::Result<Command> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "this operating system has no sandbox Horon can use",
    ))
}

#[cfg(target_os = "linux")]
pub(crate) fn confine(mut command: Command, limits: &Confinement) -> io::Result<Command> {
    use std::os::fd::AsRawFd as _;
    use std::os::unix::process::CommandExt as _;

    let (ruleset, version) = landlock::ruleset(&limits.writable)?;
    let mut denied = Vec::new();
    if version < landlock::TRUNCATE_VERSION {
        // This Landlock does not see a file being cut by path. The call is rare;
        // programs cut files they have opened for writing.
        denied.push(libc::SYS_truncate);
    }
    if !limits.network {
        // An io_uring opens sockets without a `socket` call.
        denied.push(SYS_IO_URING_SETUP);
    }
    let filter = if denied.is_empty() {
        None
    } else {
        Some(seccomp::program(&denied, !limits.network)?)
    };
    // `prctl` takes words, and the kernel refuses unused ones that are not zero.
    const ZERO: libc::c_ulong = 0;
    const ONE: libc::c_ulong = 1;
    // SAFETY: the closure runs in the forked child, where only async-signal-safe
    // calls are allowed. It makes system calls on values built before the fork,
    // and allocates nothing.
    unsafe {
        command.pre_exec(move || {
            // Both calls below require it: the child gains no rights by `exec`.
            check(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, ONE, ZERO, ZERO, ZERO).into())?;
            check(libc::syscall(landlock::SYS_RESTRICT_SELF, ruleset.as_raw_fd(), 0))?;
            match &filter {
                Some(filter) => seccomp::install(filter),
                None => Ok(()),
            }
        });
    }
    Ok(command)
}

/// The same number on every architecture.
#[cfg(target_os = "linux")]
const SYS_IO_URING_SETUP: libc::c_long = 425;

#[cfg(target_os = "linux")]
fn check(answer: libc::c_long) -> io::Result<libc::c_long> {
    if answer < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(answer)
}

#[cfg(target_os = "linux")]
mod landlock {
    use std::ffi::CString;
    use std::io;
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::{Path, PathBuf};

    // The same numbers on every architecture; the C library has no wrappers.
    const SYS_CREATE_RULESET: libc::c_long = 444;
    const SYS_ADD_RULE: libc::c_long = 445;
    pub(super) const SYS_RESTRICT_SELF: libc::c_long = 446;

    const CREATE_RULESET_VERSION: u32 = 1;
    const RULE_PATH_BENEATH: libc::c_int = 1;

    const WRITE_FILE: u64 = 1 << 1;
    /// Create, delete and rename entries of every kind.
    const CHANGE_ENTRIES: u64 = 0b1_1111_1111 << 4;
    const REFER: u64 = 1 << 13;
    const TRUNCATE: u64 = 1 << 14;

    /// The first version that moves files between folders.
    const REFER_VERSION: libc::c_long = 2;
    /// The first version that sees `truncate`.
    pub(super) const TRUNCATE_VERSION: libc::c_long = 3;

    /// Devices and shared memory that ordinary programs write to.
    const DEVICES: [&str; 8] = [
        "/dev/null",
        "/dev/zero",
        "/dev/full",
        "/dev/random",
        "/dev/urandom",
        "/dev/tty",
        "/dev/pts",
        "/dev/shm",
    ];

    /// `struct landlock_ruleset_attr` of the first version. Later versions add
    /// fields, which the kernel takes as zero from the size that is passed.
    #[repr(C)]
    struct RulesetAttr {
        handled_access_fs: u64,
    }

    /// `struct landlock_path_beneath_attr`.
    #[repr(C, packed)]
    struct PathBeneathAttr {
        allowed_access: u64,
        parent_fd: i32,
    }

    /// Rules that forbid every change outside `writable`, and this kernel's
    /// Landlock version.
    pub(super) fn ruleset(writable: &[PathBuf]) -> io::Result<(OwnedFd, libc::c_long)> {
        // SAFETY: a null attribute of size zero with this flag only asks for the version.
        let version = unsafe {
            libc::syscall(
                SYS_CREATE_RULESET,
                std::ptr::null::<RulesetAttr>(),
                0usize,
                CREATE_RULESET_VERSION,
            )
        };
        if version < 1 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "this kernel has no Landlock (Linux 5.13 or later, not switched off at boot)",
            ));
        }
        let mut changes = WRITE_FILE | CHANGE_ENTRIES;
        if version >= REFER_VERSION {
            changes |= REFER;
        }
        if version >= TRUNCATE_VERSION {
            changes |= TRUNCATE;
        }
        let attr = RulesetAttr {
            handled_access_fs: changes,
        };
        // SAFETY: `attr` is a live structure of the size that is passed.
        let created = super::check(unsafe {
            libc::syscall(
                SYS_CREATE_RULESET,
                std::ptr::from_ref(&attr),
                std::mem::size_of::<RulesetAttr>(),
                0u32,
            )
        })?;
        let created = i32::try_from(created).map_err(io::Error::other)?;
        // SAFETY: the kernel just returned this descriptor, and nothing else owns it.
        let ruleset = unsafe { OwnedFd::from_raw_fd(created) };
        for path in DEVICES
            .iter()
            .map(Path::new)
            .chain(writable.iter().map(PathBuf::as_path))
        {
            allow(&ruleset, path, changes)?;
        }
        Ok((ruleset, version))
    }

    /// Allow `changes` at `path` and below. A path that does not exist is skipped.
    fn allow(ruleset: &OwnedFd, path: &Path, changes: u64) -> io::Result<()> {
        let name = CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: `name` is a NUL-terminated string that outlives the call.
        let opened = unsafe { libc::open(name.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
        if opened < 0 {
            let error = io::Error::last_os_error();
            return match error.kind() {
                io::ErrorKind::NotFound => Ok(()),
                _ => Err(error),
            };
        }
        // SAFETY: `open` just returned this descriptor, and nothing else owns it.
        let opened = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(opened) });
        let folder = opened.metadata()?.is_dir();
        let attr = PathBeneathAttr {
            // The kernel refuses folder rights on a rule for a single file.
            allowed_access: if folder {
                changes
            } else {
                changes & (WRITE_FILE | TRUNCATE)
            },
            parent_fd: opened.as_raw_fd(),
        };
        // SAFETY: `attr` and both descriptors are alive during the call.
        super::check(unsafe {
            libc::syscall(
                SYS_ADD_RULE,
                ruleset.as_raw_fd(),
                RULE_PATH_BENEATH,
                std::ptr::from_ref(&attr),
                0u32,
            )
        })?;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod seccomp {
    use std::io;

    // Classic BPF operations on the 32-bit accumulator.
    const LOAD: u16 = 0x20;
    const JUMP_EQUAL: u16 = 0x15;
    const JUMP_AT_LEAST: u16 = 0x35;
    const RETURN: u16 = 0x06;

    const ALLOW: u32 = 0x7fff_0000;
    /// Fail the call with `EPERM`.
    const DENY: u32 = 0x0005_0000 | libc::EPERM as u32;

    // Offsets in `struct seccomp_data`. Both architectures below are little-endian,
    // so the low half of an argument comes first.
    const CALL: u32 = 0;
    const ARCHITECTURE: u32 = 4;
    const FIRST_ARGUMENT: u32 = 16;

    #[cfg(target_arch = "x86_64")]
    const NATIVE: Option<u32> = Some(0xC000_003E);
    #[cfg(target_arch = "aarch64")]
    const NATIVE: Option<u32> = Some(0xC000_00B7);
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    const NATIVE: Option<u32> = None;

    /// Set in the call numbers of the x32 interface, which x86-64 kernels accept too.
    const X32: u32 = 0x4000_0000;

    fn step(code: u16, value: u32, matched: u8, unmatched: u8) -> libc::sock_filter {
        libc::sock_filter {
            code,
            jt: matched,
            jf: unmatched,
            k: value,
        }
    }

    /// A filter that denies `denied` and, with `local_only`, every socket that is
    /// not a Unix socket.
    pub(super) fn program(denied: &[libc::c_long], local_only: bool) -> io::Result<Vec<libc::sock_filter>> {
        let native = NATIVE.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "the sandbox can filter system calls on x86-64 and arm64 only",
            )
        })?;
        let deny = step(RETURN, DENY, 0, 0);
        let mut steps = vec![
            // Calls of another architecture have other numbers, so none pass.
            step(LOAD, ARCHITECTURE, 0, 0),
            step(JUMP_EQUAL, native, 1, 0),
            deny,
            step(LOAD, CALL, 0, 0),
            step(JUMP_AT_LEAST, X32, 0, 1),
            deny,
        ];
        let number = |call: libc::c_long| u32::try_from(call).map_err(io::Error::other);
        for &call in denied {
            steps.extend([step(JUMP_EQUAL, number(call)?, 0, 1), deny]);
        }
        if local_only {
            steps.extend([
                step(JUMP_EQUAL, number(libc::SYS_socket)?, 0, 3),
                step(LOAD, FIRST_ARGUMENT, 0, 0),
                step(JUMP_EQUAL, libc::AF_UNIX as u32, 1, 0),
                deny,
            ]);
        }
        steps.push(step(RETURN, ALLOW, 0, 0));
        Ok(steps)
    }

    /// Filter the calls of this thread and of everything it becomes or starts.
    pub(super) fn install(steps: &[libc::sock_filter]) -> io::Result<()> {
        let program = libc::sock_fprog {
            // At most a few dozen steps, far below the kernel's limit of 4096.
            len: steps.len() as libc::c_ushort,
            filter: steps.as_ptr().cast_mut(),
        };
        // SAFETY: the kernel copies the live program during the call and does not
        // write through the pointer.
        super::check(
            unsafe {
                libc::prctl(
                    libc::PR_SET_SECCOMP,
                    libc::c_ulong::from(libc::SECCOMP_MODE_FILTER),
                    std::ptr::from_ref(&program),
                )
            }
            .into(),
        )?;
        Ok(())
    }
}
