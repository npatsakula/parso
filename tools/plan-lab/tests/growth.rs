//! Work that grows with the input grows as the input does: each run is
//! measured at n, 4n and 16n, by instructions retired (where the kernel
//! counts them), bytes allocated and the most held at once, never by
//! time, and no step costs more than 5x the one before.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The allocator, counting the bytes held, the most held at once and
/// all the bytes ever asked for.
struct Counting;
static HELD: AtomicU64 = AtomicU64::new(0);
static MOST: AtomicU64 = AtomicU64::new(0);
static TOTAL: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let size = layout.size() as u64;
        let held = HELD.fetch_add(size, Relaxed) + size;
        MOST.fetch_max(held, Relaxed);
        TOTAL.fetch_add(size, Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        HELD.fetch_sub(layout.size() as u64, Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// Instructions retired so far, where the kernel says; 0 elsewhere.
fn instructions() -> u64 {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return parso_plan_lab::counters::retired()[0];
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    0
}

/// One run's (instructions, bytes allocated, most held above the start),
/// the least of three.
fn cost(run: &dyn Fn()) -> (u64, u64, u64) {
    let mut least = (u64::MAX, u64::MAX, u64::MAX);
    for _ in 0..3 {
        let held = HELD.load(Relaxed);
        MOST.store(held, Relaxed);
        let (total, ins) = (TOTAL.load(Relaxed), instructions());
        run();
        let got = (instructions() - ins, TOTAL.load(Relaxed) - total, MOST.load(Relaxed) - held);
        least = (least.0.min(got.0), least.1.min(got.1), least.2.min(got.2));
    }
    least
}

/// The growth tests one at a time: the counters are the process's.
static ONE: Mutex<()> = Mutex::new(());

/// `run` at n, 4n and 16n: each step at most 5x the one before, by each
/// measure.
fn linear(name: &str, n: usize, run: impl Fn(usize)) {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut before: Option<(u64, u64, u64)> = None;
    for size in [n, 4 * n, 16 * n] {
        let now = cost(&|| run(size));
        eprintln!("{name} at {size}: {now:?}");
        if let Some(was) = before {
            for (what, a, b) in [("instructions", was.0, now.0), ("bytes", was.1, now.1), ("peak", was.2, now.2)] {
                assert!(b <= 5 * a.max(1), "{name}: {what} {a} at {} to {b} at {size}", size / 4);
            }
        }
        before = Some(now);
    }
}

/// n elements nested, each with a 64-byte name.
fn nested(n: usize) -> String {
    let name = |i: usize| format!("e{i:063}");
    let mut doc: String = (0..n).map(|i| format!("<{}>", name(i))).collect();
    doc.extend((0..n).rev().map(|i| format!("</{}>", name(i))));
    doc
}

#[test]
fn xml_streaming_deep_names() {
    use parso_xml::{Limits, Xml};
    let events = |doc: &str, n: usize| {
        let mut r = Xml::with_limits(Limits::depth(n)).events_reader(doc.as_bytes());
        let mut seen = Vec::new();
        while let Some(ev) = r.next_event().unwrap() {
            seen.push(format!("{ev:?}"));
        }
        seen
    };
    let doc = nested(1000);
    let mut resident = Xml::with_limits(Limits::depth(1000)).events(&doc);
    let mut want = Vec::new();
    while let Some(ev) = resident.next_event().unwrap() {
        want.push(format!("{ev:?}"));
    }
    assert_eq!(events(&doc, 1000), want);
    linear("xml streaming deep names", 1000, |n| {
        let doc = nested(n);
        let mut r = Xml::with_limits(Limits::depth(n)).events_reader(doc.as_bytes());
        while r.next_event().unwrap().is_some() {}
    });
}
