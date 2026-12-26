//! Input from an untrusted hand: what reading it may cost.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// The allocator, counting the bytes held and the most held at once.
struct Peak;
static HELD: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Peak {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let held = HELD.fetch_add(layout.size(), Relaxed) + layout.size();
        MOST.fetch_max(held, Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOC: Peak = Peak;

/// The most memory `f` holds at once above what was held before.
fn most_held(f: impl FnOnce()) -> usize {
    let before = HELD.load(Relaxed);
    MOST.store(before, Relaxed);
    f();
    MOST.load(Relaxed) - before
}

/// A recovering parse of brackets opened and never closed holds memory
/// linear in them, at most a kilobyte for each bracket more, where a
/// repair's search held a copy of the parse's stack for each way it
/// tried. (Saying the first error holds some 3 MB, whatever the length.)
#[test]
fn a_recovering_parse_of_open_brackets_is_linear() {
    let held = |n: usize| {
        let text = "(".repeat(n);
        most_held(|| {
            std::hint::black_box(parso_nix::parse_recovering(&text));
        })
    };
    let _ = held(1);
    for n in [1_000, 4_000] {
        let (one, four) = (held(n), held(4 * n));
        let each = four.saturating_sub(one) / (3 * n);
        assert!(each < 1024, "from {n} brackets to {}: {each} bytes each", 4 * n);
    }
}
