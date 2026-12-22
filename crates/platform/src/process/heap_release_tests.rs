//! The heap release through the facade, against this process's real memory.

use super::release_free_heap;

const BLOCK: usize = 512;
const BLOCKS: usize = 100_000;

/// The memory this process costs the system.
#[cfg(not(target_os = "macos"))]
fn cost() -> u64 {
    super::process_memory_facts()
        .rss_bytes
        .expect("this process's resident size is readable")
}

/// The memory this process costs the system.
///
/// A Mac counts a page that was given back as resident until something else
/// needs it, so only the footprint shows a release.
#[cfg(target_os = "macos")]
fn cost() -> u64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: the flavor names the struct the pointer refers to, and this process
    // may always ask about itself.
    let result = unsafe { libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V2, usage.as_mut_ptr().cast()) };
    assert_eq!(result, 0, "this process's footprint is readable");
    // SAFETY: a zero return means the struct was filled in.
    unsafe { usage.assume_init() }.ri_phys_footprint
}

#[test]
fn a_heap_release_gives_back_what_freed_small_blocks_held() {
    let before = cost();
    let blocks: Vec<Box<[u8; BLOCK]>> = (0..BLOCKS).map(|_| Box::new([1; BLOCK])).collect();
    let held = cost().saturating_sub(before);
    assert!(held > 40 << 20, "50 MB of live blocks read as {held} bytes");

    drop(std::hint::black_box(blocks));
    if !release_free_heap() {
        // This allocator has no such call, which is the documented answer.
        return;
    }
    let kept = cost().saturating_sub(before);
    assert!(kept < held / 4, "{kept} of {held} bytes were kept");
}
