unsafe extern "C" {
    fn fork() -> i32;
    fn pipe(fds: *mut i32) -> i32;
    fn close(fd: i32) -> i32;
    fn read(fd: i32, buffer: *mut std::ffi::c_void, count: usize) -> isize;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn _exit(code: i32) -> !;
}

/// A forked child that keeps its copy of every open description, and with it the
/// writer lock, until this value is dropped.
pub(super) struct ForkedCopy {
    pid: i32,
    release: i32,
}

impl ForkedCopy {
    /// Forks the test process. The child runs nothing but async-signal-safe
    /// calls: it waits for the release pipe to close, then leaves.
    pub(super) fn of_current_process() -> Self {
        let mut ends = [0i32; 2];
        assert_eq!(unsafe { pipe(ends.as_mut_ptr()) }, 0, "the release pipe must open");
        let pid = unsafe { fork() };
        assert!(pid >= 0, "fork failed");
        if pid == 0 {
            let mut byte = [0u8; 1];
            unsafe {
                close(ends[1]);
                while read(ends[0], byte.as_mut_ptr().cast(), 1) > 0 {}
                close(ends[0]);
                _exit(0);
            }
        }
        unsafe { close(ends[0]) };
        Self { pid, release: ends[1] }
    }
}

impl Drop for ForkedCopy {
    fn drop(&mut self) {
        let mut status = 0;
        unsafe {
            close(self.release);
            waitpid(self.pid, &mut status, 0);
        }
    }
}
