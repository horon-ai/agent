//! The heap release through the facade, against this process's real memory.

use super::{process_memory_facts, release_free_heap};

const BLOCK: usize = 512;
const BLOCKS: usize = 100_000;

fn resident() -> u64 {
    process_memory_facts()
        .rss_bytes
        .expect("this process's resident size is readable")
}

#[test]
fn a_heap_release_gives_back_what_freed_small_blocks_held() {
    let before = resident();
    let blocks: Vec<Box<[u8; BLOCK]>> = (0..BLOCKS).map(|_| Box::new([1; BLOCK])).collect();
    let held = resident().saturating_sub(before);
    assert!(held > 40 << 20, "50 MB of live blocks read as {held} bytes");

    drop(std::hint::black_box(blocks));
    let Some(_released) = release_free_heap() else {
        // This allocator has no such call, which is the documented answer.
        return;
    };
    let kept = resident().saturating_sub(before);
    assert!(kept < held / 4, "{kept} of {held} bytes stayed resident");
}
