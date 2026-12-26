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

/// One test at a time: the one counts what all hold, the other times.
static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The most memory `f` holds at once above what was held before.
fn most_held(f: impl FnOnce()) -> usize {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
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

/// Selects one after another, `a.a.a…`, are lexed in time linear in
/// them: at each name the walk of a path, which must come to a `/`,
/// read to the end of the input and backed up, and does so once. 80,000
/// of them took 6.3 s. The bound is on the RATIO of an eight-fold step —
/// linear is 8, quadratic 64 — and is 48 and not 24 so that a parallel
/// test runner, running this beside the workspace's other suites, does
/// not trip it on a burst of load (three runs under cargo-nextest's
/// three-combo verify did, each retry included); a quadratic walk is
/// still refused by a wide margin.
#[test]
fn a_long_select_is_lexed_in_linear_time() {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let time = |n: usize| {
        let text = format!("x{}", ".a".repeat(n));
        (0..3)
            .map(|_| {
                let at = std::time::Instant::now();
                assert!(parso_nix::parse(&text).is_ok());
                at.elapsed()
            })
            .min()
            .unwrap()
    };
    let (n, eight) = (time(20_000), time(160_000));
    assert!(eight < n * 48, "{n:?} for 20,000, {eight:?} for 160,000");
}

/// A recovering parse nested past the limit says so, with no tree:
/// the repairs find nothing to repair, and once left it no error.
#[test]
fn a_recovering_parse_past_the_nesting_limit_says_so() {
    let text = format!("{}1{}", "(".repeat(513), ")".repeat(513));
    let got = parso_nix::parse_recovering(&text);
    assert!(got.tree.is_none() && got.lossless.is_none());
    assert_eq!(got.errors.len(), 1, "{:?}", got.errors);
    assert!(matches!(got.errors[0].kind(), parso_nix::ErrorKind::Limit { .. }), "{:?}", got.errors);
}
