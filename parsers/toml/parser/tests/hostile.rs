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
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let held = HELD.fetch_add(size, Relaxed) + size;
        MOST.fetch_max(held, Relaxed);
        HELD.fetch_sub(layout.size(), Relaxed);
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static ALLOC: Peak = Peak;

/// The most memory `f` holds at once above what was held before, a
/// byte of `text`.
fn per_byte(text: &str, f: impl FnOnce(&str)) -> f64 {
    let before = HELD.load(Relaxed);
    MOST.store(before, Relaxed);
    f(text);
    (MOST.load(Relaxed) - before) as f64 / text.len() as f64
}

/// A document of many small tables, of many keys, of an array of many
/// inline tables and of many items is held in a few dozen bytes a byte,
/// read as a document, as a `Value` and to edit — before, a table was a
/// `BTreeMap` and the grammar's tree was made whole first, some 150 to
/// 250 bytes a byte.
#[test]
fn a_document_is_held_in_a_few_dozen_bytes_a_byte() {
    let shapes: [(&str, String, f64); 5] = [
        ("tables", "[[a]]\n[a.b]\nx=1\n".repeat(20_000), 50.0),
        ("keys", (0..40_000).map(|k| format!("k{k} = {k}\n")).collect(), 30.0),
        ("dotted", (0..40_000).map(|k| format!("a.b{k} = 1\n")).collect(), 30.0),
        ("inline", format!("x = [{}]\n", "{a=1},".repeat(40_000)), 80.0),
        ("array", format!("x = [{}]\n", "1,".repeat(100_000)), 80.0),
    ];
    for (name, text, most) in &shapes {
        let held = [
            per_byte(text, |text| drop(parso_toml::Document::parse(text).unwrap())),
            per_byte(text, |text| drop(parso_toml::Document::parse(text).unwrap().read::<parso_toml::Value>().unwrap())),
            per_byte(text, |text| drop(parso_toml::Editor::parse(text).unwrap())),
        ];
        for (how, held) in ["a document", "a value", "to edit"].iter().zip(held) {
            assert!(held <= *most, "{name} read as {how}: {held:.1} bytes a byte");
        }
    }
}
