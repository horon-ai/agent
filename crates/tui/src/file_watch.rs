//! OS-backed file change watcher for TUI live reload.
//!
//! Instead of waking the idle frame loop every half second to `stat` settings,
//! theme, keybinding, and command paths, this module blocks a dedicated thread
//! in the kernel (`inotify` on Linux, `kqueue` `EVFILT_VNODE` on macOS) and
//! unparks the frame loop only when one of the watched paths or its nearest
//! existing parent directory changes. Targets without a native watcher (or any
//! setup that exceeds the descriptor cap) fall back seamlessly to the existing
//! polling cadence.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, Thread};

/// Paths the watcher observes: explicit files plus command directories whose
/// direct children are reloaded when edited.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct WatchSet {
    pub files: Vec<PathBuf>,
    pub dirs: Vec<PathBuf>,
}

/// Event-driven watcher handle owned by the TUI event loop.
pub(crate) struct FileWatcher {
    shared: Arc<Shared>,
    backend: imp::Backend,
}

struct Shared {
    targets: Mutex<WatchSet>,
    dirty: AtomicBool,
    active: AtomicBool,
    stop: AtomicBool,
    reader: Thread,
}

impl FileWatcher {
    /// Start watching `initial` and unpark the calling thread whenever a target
    /// changes. Returns `None` on platforms without a native watcher or if the
    /// OS watcher cannot be initialized.
    pub(crate) fn start(initial: WatchSet) -> Option<Self> {
        let shared = Arc::new(Shared {
            targets: Mutex::new(initial),
            dirty: AtomicBool::new(false),
            active: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            reader: thread::current(),
        });
        let backend = imp::Backend::start(Arc::clone(&shared))?;
        Some(Self { shared, backend })
    }

    /// Whether the OS watcher is covering the current watch set without needing
    /// periodic polling fallback.
    pub(crate) fn is_active(&self) -> bool {
        self.shared.active.load(Ordering::Acquire)
    }

    /// Consume the dirty flag set when a watched path changed.
    pub(crate) fn take_dirty(&self) -> bool {
        self.shared.dirty.swap(false, Ordering::AcqRel)
    }

    /// Replace the watched paths when the session directory or active theme
    /// file changes.
    pub(crate) fn update(&self, next: WatchSet) {
        let mut guard = self
            .shared
            .targets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *guard == next {
            return;
        }
        *guard = next;
        drop(guard);
        self.backend.wake();
    }
}

impl Drop for FileWatcher {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.backend.wake();
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{Shared, WatchSet};
    use std::collections::{HashMap, HashSet};
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::thread;

    const MASK: u32 = libc::IN_CREATE
        | libc::IN_MOVED_TO
        | libc::IN_MOVED_FROM
        | libc::IN_MODIFY
        | libc::IN_CLOSE_WRITE
        | libc::IN_DELETE
        | libc::IN_ATTRIB
        | libc::IN_MOVE_SELF
        | libc::IN_DELETE_SELF;

    pub(super) struct Backend {
        wake_write: libc::c_int,
        worker: Option<thread::JoinHandle<()>>,
    }

    impl Backend {
        pub(super) fn start(shared: Arc<Shared>) -> Option<Self> {
            let inotify_fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) };
            if inotify_fd < 0 {
                return None;
            }
            let mut pipe_fds = [0 as libc::c_int; 2];
            if unsafe { libc::pipe(pipe_fds.as_mut_ptr()) } != 0 {
                unsafe { libc::close(inotify_fd) };
                return None;
            }
            let (wake_read, wake_write) = (pipe_fds[0], pipe_fds[1]);
            for fd in [wake_read, wake_write] {
                unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
                let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
                if flags >= 0 {
                    unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
                }
            }
            let worker = match thread::Builder::new()
                .name("tui-watch".into())
                .spawn(move || run_loop(inotify_fd, wake_read, shared))
            {
                Ok(worker) => worker,
                Err(_) => {
                    unsafe {
                        libc::close(wake_read);
                        libc::close(wake_write);
                        libc::close(inotify_fd);
                    }
                    return None;
                }
            };
            Some(Self {
                wake_write,
                worker: Some(worker),
            })
        }

        pub(super) fn wake(&self) {
            let byte = 1u8;
            unsafe { libc::write(self.wake_write, std::ptr::from_ref(&byte).cast(), 1) };
        }
    }

    impl Drop for Backend {
        fn drop(&mut self) {
            self.wake();
            if let Some(worker) = self.worker.take() {
                drop(worker.join());
            }
            unsafe { libc::close(self.wake_write) };
        }
    }

    fn run_loop(inotify_fd: libc::c_int, wake_read: libc::c_int, shared: Arc<Shared>) {
        let mut watches: HashMap<PathBuf, libc::c_int> = HashMap::new();
        sync_watches(inotify_fd, &mut watches, &shared, false);

        let mut poll_fds = [
            libc::pollfd {
                fd: inotify_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_read,
                events: libc::POLLIN,
                revents: 0,
            },
        ];

        loop {
            if shared.stop.load(Ordering::Acquire) {
                break;
            }
            poll_fds[0].revents = 0;
            poll_fds[1].revents = 0;
            let ready = unsafe { libc::poll(poll_fds.as_mut_ptr(), 2, -1) };
            if ready < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                shared.active.store(false, Ordering::Release);
                shared.reader.unpark();
                break;
            }
            if (poll_fds[1].revents & libc::POLLIN) != 0 {
                drain_pipe(wake_read);
                if shared.stop.load(Ordering::Acquire) {
                    break;
                }
                sync_watches(inotify_fd, &mut watches, &shared, false);
            }
            if (poll_fds[0].revents & libc::POLLIN) != 0 && drain_inotify(inotify_fd) {
                shared.dirty.store(true, Ordering::Release);
                sync_watches(inotify_fd, &mut watches, &shared, true);
                shared.reader.unpark();
            }
        }

        for wd in watches.into_values() {
            unsafe { libc::inotify_rm_watch(inotify_fd, wd) };
        }
        unsafe {
            libc::close(wake_read);
            libc::close(inotify_fd);
        }
    }

    fn drain_pipe(fd: libc::c_int) {
        let mut buf = [0u8; 256];
        while unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
    }

    /// Drain all queued inotify events and report whether any real filesystem
    /// change (anything other than kernel-synthesized `IN_IGNORED`) occurred.
    fn drain_inotify(fd: libc::c_int) -> bool {
        let mut buf = [0u8; 4096];
        let header_size = std::mem::size_of::<libc::inotify_event>();
        let mut saw_change = false;
        loop {
            let read = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if read <= 0 {
                break;
            }
            let total = read as usize;
            let mut offset = 0usize;
            while offset + header_size <= total {
                let event = unsafe { std::ptr::read_unaligned(buf.as_ptr().add(offset).cast::<libc::inotify_event>()) };
                if (event.mask & !libc::IN_IGNORED) != 0 {
                    saw_change = true;
                }
                let step = header_size.saturating_add(event.len as usize);
                if step == 0 {
                    break;
                }
                offset = offset.saturating_add(step);
            }
        }
        saw_change
    }

    fn sync_watches(
        inotify_fd: libc::c_int,
        watches: &mut HashMap<PathBuf, libc::c_int>,
        shared: &Shared,
        refresh_existing: bool,
    ) {
        let targets = shared
            .targets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let desired = collect_inotify_paths(&targets);

        let mut removed_any = false;
        if refresh_existing {
            for (_, wd) in watches.drain() {
                unsafe { libc::inotify_rm_watch(inotify_fd, wd) };
                removed_any = true;
            }
        } else {
            watches.retain(|path, wd| {
                if desired.contains(path) {
                    true
                } else {
                    unsafe { libc::inotify_rm_watch(inotify_fd, *wd) };
                    removed_any = true;
                    false
                }
            });
        }
        if removed_any {
            // Discard kernel-synthesized `IN_IGNORED` notifications from the
            // watches removed above so they never cause an extra wakeup.
            drain_inotify(inotify_fd);
        }

        let mut all_ok = true;
        for path in desired {
            if watches.contains_key(&path) {
                continue;
            }
            let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
                all_ok = false;
                continue;
            };
            let wd = unsafe { libc::inotify_add_watch(inotify_fd, c_path.as_ptr(), MASK) };
            if wd >= 0 {
                watches.insert(path, wd);
            } else {
                all_ok = false;
            }
        }
        shared.active.store(all_ok && !watches.is_empty(), Ordering::Release);
    }

    fn collect_inotify_paths(targets: &WatchSet) -> HashSet<PathBuf> {
        let mut out = HashSet::new();
        for file in &targets.files {
            if file.exists() {
                out.insert(file.clone());
            }
            if let Some(existing) = file.parent().and_then(nearest_existing_dir_or_self) {
                out.insert(existing);
            }
        }
        for dir in &targets.dirs {
            if let Some(existing) = nearest_existing_dir_or_self(dir) {
                out.insert(existing);
            }
        }
        out
    }

    fn nearest_existing_dir_or_self(path: &Path) -> Option<PathBuf> {
        let mut cursor = Some(path);
        while let Some(current) = cursor {
            if current.exists() {
                return Some(current.to_path_buf());
            }
            cursor = current.parent();
        }
        None
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{Shared, WatchSet};
    use std::collections::HashSet;
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::thread;

    const WAKE_IDENT: usize = 1;
    /// Cap per-file descriptors inside watched command directories so a huge
    /// folder falls back to polling instead of exhausting file descriptors.
    const MAX_DIR_FILES: usize = 64;

    const VNODE_FLAGS: u32 = libc::NOTE_WRITE
        | libc::NOTE_EXTEND
        | libc::NOTE_ATTRIB
        | libc::NOTE_RENAME
        | libc::NOTE_DELETE
        | libc::NOTE_REVOKE;

    pub(super) struct Backend {
        kq: libc::c_int,
        worker: Option<thread::JoinHandle<()>>,
    }

    impl Backend {
        pub(super) fn start(shared: Arc<Shared>) -> Option<Self> {
            let kq = unsafe { libc::kqueue() };
            if kq < 0 {
                return None;
            }
            unsafe { libc::fcntl(kq, libc::F_SETFD, libc::FD_CLOEXEC) };
            let user_event = libc::kevent {
                ident: WAKE_IDENT,
                filter: libc::EVFILT_USER,
                flags: libc::EV_ADD | libc::EV_CLEAR,
                fflags: 0,
                data: 0,
                udata: std::ptr::null_mut(),
            };
            if unsafe { libc::kevent(kq, &user_event, 1, std::ptr::null_mut(), 0, std::ptr::null()) } < 0 {
                unsafe { libc::close(kq) };
                return None;
            }
            let worker = match thread::Builder::new()
                .name("tui-watch".into())
                .spawn(move || run_loop(kq, shared))
            {
                Ok(worker) => worker,
                Err(_) => {
                    unsafe { libc::close(kq) };
                    return None;
                }
            };
            Some(Self {
                kq,
                worker: Some(worker),
            })
        }

        pub(super) fn wake(&self) {
            let trigger = libc::kevent {
                ident: WAKE_IDENT,
                filter: libc::EVFILT_USER,
                flags: 0,
                fflags: libc::NOTE_TRIGGER,
                data: 0,
                udata: std::ptr::null_mut(),
            };
            unsafe { libc::kevent(self.kq, &trigger, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
        }
    }

    impl Drop for Backend {
        fn drop(&mut self) {
            self.wake();
            if let Some(worker) = self.worker.take() {
                drop(worker.join());
            }
            unsafe { libc::close(self.kq) };
        }
    }

    fn run_loop(kq: libc::c_int, shared: Arc<Shared>) {
        let mut open_fds: Vec<libc::c_int> = Vec::new();
        sync_watches(kq, &mut open_fds, &shared);

        let mut events = [unsafe { std::mem::zeroed::<libc::kevent>() }; 16];
        loop {
            if shared.stop.load(Ordering::Acquire) {
                break;
            }
            let count = unsafe {
                libc::kevent(
                    kq,
                    std::ptr::null(),
                    0,
                    events.as_mut_ptr(),
                    events.len() as libc::c_int,
                    std::ptr::null(),
                )
            };
            if count < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                shared.active.store(false, Ordering::Release);
                shared.reader.unpark();
                break;
            }
            let mut saw_vnode = false;
            let mut saw_user = false;
            for event in &events[..count as usize] {
                if event.filter == libc::EVFILT_USER {
                    saw_user = true;
                } else if event.filter == libc::EVFILT_VNODE {
                    saw_vnode = true;
                }
            }
            if saw_user && shared.stop.load(Ordering::Acquire) {
                break;
            }
            if saw_vnode {
                shared.dirty.store(true, Ordering::Release);
                sync_watches(kq, &mut open_fds, &shared);
                shared.reader.unpark();
            } else if saw_user {
                sync_watches(kq, &mut open_fds, &shared);
            }
        }

        for fd in open_fds {
            unsafe { libc::close(fd) };
        }
    }

    fn sync_watches(kq: libc::c_int, open_fds: &mut Vec<libc::c_int>, shared: &Shared) {
        // Closing a watched vnode descriptor automatically removes its kevent.
        for fd in open_fds.drain(..) {
            unsafe { libc::close(fd) };
        }
        let targets = shared
            .targets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let Some(paths) = collect_kqueue_paths(&targets) else {
            shared.active.store(false, Ordering::Release);
            return;
        };
        let mut all_ok = true;
        for path in paths {
            let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
                all_ok = false;
                continue;
            };
            let fd = unsafe { libc::open(c_path.as_ptr(), libc::O_EVTONLY | libc::O_CLOEXEC) };
            if fd < 0 {
                all_ok = false;
                continue;
            }
            let change = libc::kevent {
                ident: fd as usize,
                filter: libc::EVFILT_VNODE,
                flags: libc::EV_ADD | libc::EV_CLEAR,
                fflags: VNODE_FLAGS,
                data: 0,
                udata: std::ptr::null_mut(),
            };
            if unsafe { libc::kevent(kq, &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) } < 0 {
                unsafe { libc::close(fd) };
                all_ok = false;
                continue;
            }
            open_fds.push(fd);
        }
        shared.active.store(all_ok && !open_fds.is_empty(), Ordering::Release);
    }

    fn collect_kqueue_paths(targets: &WatchSet) -> Option<Vec<PathBuf>> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut push_unique = |path: PathBuf| {
            if seen.insert(path.clone()) {
                out.push(path);
            }
        };
        for file in &targets.files {
            if file.exists() {
                push_unique(file.clone());
            }
            if let Some(parent) = file.parent().and_then(nearest_existing) {
                push_unique(parent);
            }
        }
        let mut dir_files = 0usize;
        for dir in &targets.dirs {
            if let Some(existing) = nearest_existing(dir) {
                push_unique(existing);
            }
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_file() {
                        dir_files += 1;
                        if dir_files > MAX_DIR_FILES {
                            return None;
                        }
                        push_unique(path);
                    }
                }
            }
        }
        Some(out)
    }

    fn nearest_existing(path: &Path) -> Option<PathBuf> {
        let mut cursor = Some(path);
        while let Some(current) = cursor {
            if current.exists() {
                return Some(current.to_path_buf());
            }
            cursor = current.parent();
        }
        None
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod imp {
    use super::Shared;
    use std::sync::Arc;

    pub(super) struct Backend;

    impl Backend {
        pub(super) fn start(shared: Arc<Shared>) -> Option<Self> {
            let _reader = &shared.reader;
            None
        }

        pub(super) fn wake(&self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::{FileWatcher, WatchSet};
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    fn writing_a_watched_file_marks_dirty_and_unparks_the_reader() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("tui.toml");
        let Some(watcher) = FileWatcher::start(WatchSet {
            files: vec![target.clone()],
            dirs: Vec::new(),
        }) else {
            return;
        };
        assert!(watcher.is_active());
        assert!(!watcher.take_dirty());

        let writer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(25));
            std::fs::write(&target, "theme = \"dark\"\n").expect("write watched file");
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        while !watcher.take_dirty() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "watcher never reported file creation");
            thread::park_timeout(remaining);
        }
        writer.join().expect("writer finished");
    }
}
