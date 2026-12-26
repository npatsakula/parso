//! What a hostile input costs as it grows: at sizes n, 4n and 16n each
//! step may cost five times the one before, in instructions retired
//! (macOS on Apple silicon; elsewhere bytes only) and in bytes allocated.
//! Never wall time. A cost that is quadratic in the input is sixteen.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::{self, Acquire, Relaxed, Release}};

/// The allocator, counting the bytes held, the most held at once, and
/// every byte ever asked for.
struct Counting;
static HELD: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);
static TOTAL: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if MEASURE.with(Cell::get) {
            let held = HELD.fetch_add(layout.size(), Relaxed) + layout.size();
            MOST.fetch_max(held, Relaxed);
            TOTAL.fetch_add(layout.size(), Relaxed);
        }
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if MEASURE.with(Cell::get) {
            HELD.fetch_sub(layout.size(), Relaxed);
        }
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// Whether this thread's allocations are being measured: the counting
/// allocator counts only a measuring thread's, so another thread's work
/// in flight — a test's set-up, the harness's own — can neither add to
/// a window nor hold a baseline high and free it inside one, which once
/// gave the trailers' peak as a clean zero and bson's as a third of its
/// truth (seen under a loaded machine, twice in verify runs).
std::thread_local! {
    static MEASURE: Cell<bool> = const { Cell::new(false) };
}

/// One measurement at a time: the instructions counter is the
/// process's — a waiter woken to spin on the holder's core is booked to
/// the open window, so the lock parks rather than spins — and a test
/// holds it through `linear` (which takes it) or around its own `cost`
/// and any set-up beside it.
///
/// The lock is hand-rolled on `park`, not a `std::sync::Mutex`: a
/// contended mutex wakes and spins on its holder's core, and the
/// instruction counter is the process's — a waiter's spin is booked to
/// whichever window is open, and the growth rows waver past their bounds
/// under load (seen twice on a busy machine: bson extjson scope's
/// instructions 5.2x, the trailers' peak a clean zero). A waiter here
/// sleeps until unparked, and its one `swap` is a handful of
/// instructions.
static ONE: Serial = Serial::new();

/// The lock of [`ONE`]: `held` taken by `swap`, the waiters parked.
struct Serial {
    held: AtomicBool,
    waiters: Mutex<Vec<std::thread::Thread>>,
}

/// [`ONE`] held: released by `Drop`.
struct Held<'a>(&'a Serial);

impl Serial {
    const fn new() -> Serial {
        Serial { held: AtomicBool::new(false), waiters: Mutex::new(Vec::new()) }
    }

    /// Takes the lock, parking where it is held: a spurious wake tries
    /// again, and a taker that slips past a woken waiter re-parks it.
    fn lock(&self) -> Held<'_> {
        if !self.held.swap(true, Ordering::Acquire) {
            return Held(self);
        }
        loop {
            let me = std::thread::current();
            {
                let mut waiting = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
                if !self.held.swap(true, Ordering::Acquire) {
                    return Held(self);
                }
                waiting.push(me);
            }
            std::thread::park();
        }
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.held.store(false, Ordering::Release);
        if let Some(next) = self.0.waiters.lock().unwrap_or_else(|e| e.into_inner()).pop() {
            next.unpark();
        }
    }
}

fn instructions() -> u64 {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return parso_plan_lab::counters::retired()[0];
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    return 0;
}

/// What `run` costs, the least of three: instructions, bytes allocated,
/// and the most held at once past what was held before.
fn cost(run: &mut dyn FnMut()) -> (u64, usize, usize) {
    let mut least = (u64::MAX, usize::MAX, usize::MAX);
    for _ in 0..3 {
        let held = HELD.load(Relaxed);
        MOST.store(held, Relaxed);
        let (total, before) = (TOTAL.load(Relaxed), instructions());
        MEASURE.with(|m| m.set(true));
        run();
        MEASURE.with(|m| m.set(false));
        let spent = (instructions() - before, TOTAL.load(Relaxed) - total, MOST.load(Relaxed) - held);
        least = (least.0.min(spent.0), least.1.min(spent.1), least.2.min(spent.2));
    }
    least
}


/// `run` at n, 4n and 16n is linear: each step costs five times the one
/// before at most in instructions and in bytes allocated, and eight times
/// in the most held at once, where a buffer's doubling can land a step
/// (each floored at 1 KiB's worth, below which noise rules); a quadratic
/// cost is sixteen.
fn linear(name: &str, n: usize, mut run: impl FnMut(usize)) {
    let _one = ONE.lock();
    let costs = [n, 4 * n, 16 * n].map(|k| cost(&mut || run(k)));
    eprintln!("{name}: (instructions, bytes, peak) at n, 4n, 16n: {costs:?}");
    let within = |a: u64, b: u64| b <= 5 * a.max(1 << 10);
    for step in costs.windows(2) {
        let ((ia, ba, pa), (ib, bb, pb)) = (step[0], step[1]);
        assert!(within(ia, ib), "{name}: instructions {costs:?}");
        assert!(within(ba as u64, bb as u64), "{name}: bytes allocated {costs:?}");
        assert!(pb as u64 <= 8 * (pa as u64).max(1 << 10), "{name}: most held {costs:?}");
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
    {
        // Under the lock, so its work is not counted to another test's run.
        let _one = ONE.lock();
        let doc = nested(1000);
        let mut resident = Xml::with_limits(Limits::depth(1000)).events(&doc);
        let mut want = Vec::new();
        while let Some(ev) = resident.next_event().unwrap() {
            want.push(format!("{ev:?}"));
        }
        assert_eq!(events(&doc, 1000), want);
    }
    linear("xml streaming deep names", 1000, |n| {
        let doc = nested(n);
        let mut r = Xml::with_limits(Limits::depth(n)).events_reader(doc.as_bytes());
        while r.next_event().unwrap().is_some() {}
    });
}


#[test]
fn xml_namespace_prefixes() {
    #[derive(parso_xml::ReadXml)]
    #[xml(ns = "urn:a")]
    struct F {
        e: Vec<u8>,
    }
    linear("xml namespace prefixes", 5000, |n| {
        let decls: String = (0..n).map(|i| format!(" xmlns:p{i}='urn:p{i}'")).collect();
        let doc = format!("<a:f xmlns:a='urn:a'{decls}>{}</a:f>", "<a:e>1</a:e>".repeat(n));
        assert_eq!(parso_xml::read::<F>(&doc, "f").unwrap().e.len(), n);
    });
}

/// `{"s": code_w_scope("", {"s": …})}` `n` deep, the innermost scope `{}`.
fn bson_scoped(n: usize) -> Vec<u8> {
    let size = |k: usize| 5 + 17 * k;
    let mut out = Vec::with_capacity(size(n));
    for k in (1..=n).rev() {
        out.extend((size(k) as u32).to_le_bytes());
        out.extend([0x0F, b's', 0]);
        out.extend(((4 + 5 + size(k - 1)) as u32).to_le_bytes());
        out.extend(1u32.to_le_bytes());
        out.push(0);
    }
    out.extend(5u32.to_le_bytes());
    out.extend(std::iter::repeat_n(0, n + 1));
    out
}

/// Scopes in scopes are each read once, and their text moved, not copied
/// at every level around it.
#[test]
fn bson_extjson_scope() {
    linear("bson extjson scope", 30, |n| {
        let doc = &bson_scoped(n);
        let v: parso_bson::Value = parso_bson::read(doc).unwrap();
        v.to_extjson_string(parso_bson::extjson::Mode::Relaxed).unwrap();
    });
}


/// 500 MessagePack arrays, each in the one before and each claiming as
/// many items as there are bytes left, then nils to 256 KiB: room made
/// at every level for what the count says would be 500 times the input
/// times a value's size.
#[test]
fn room_for_a_count_is_capped_in_bytes() {
    let (levels, size) = (500, 256 << 10);
    let _one = ONE.lock();
    let mut doc = Vec::with_capacity(size);
    for _ in 0..levels {
        let left = (size - doc.len() - 5) as u32;
        doc.push(0xdd);
        doc.extend(left.to_be_bytes());
    }
    doc.resize(size, 0xc0);
    let (_, _, peak) = cost(&mut || drop(parso_msgpack::read::<parso_msgpack::Value>(&doc)));
    eprintln!("msgpack nested counts: peak {peak} bytes of a {size}-byte input");
    assert!(peak <= 64 * size + levels * parso_core::counted::ROOM, "peak {peak}");
}


/// x509 `Name` Display: one attribute of a text of n characters.
#[test]
fn der_name_display() {
    use parso_der::grammar::put::length;
    let tlv = |tag: u8, body: &[u8]| {
        let mut out = vec![tag];
        length(&mut out, body.len()).unwrap();
        out.extend_from_slice(body);
        out
    };
    linear("der name display", 10_000, |n| {
        let atv = [&[0x06, 0x03, 0x55, 0x04, 0x03][..], &tlv(0x0c, &vec![b'a'; n])].concat();
        let name = tlv(0x30, &tlv(0x31, &tlv(0x30, &atv)));
        let name = parso_der::read::<parso_der::x509::Name<'_>>(&name).unwrap();
        assert_eq!(name.to_string().len(), n + 3);
    });
}

/// A source that gives a byte a read.
struct Trickle<'a>(&'a [u8]);

impl std::io::Read for Trickle<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.len().min(buf.len()).min(1);
        buf[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        Ok(n)
    }
}

/// A head of 4, 16 and 64 KiB that comes a byte a read is scanned for
/// its end once and read once, the same `Request` as read whole.
#[test]
fn an_http_head_a_byte_at_a_time() {
    linear("an http head a byte at a time", 4 << 10, |size| {
        let mut head = b"GET / HTTP/1.1\r\n".to_vec();
        for i in 0..60 {
            head.extend(format!("X-{i:02}: {}\r\n", "v".repeat(size / 64 - 9)).bytes());
        }
        head.extend(b"\r\n");
        assert!(head.len() <= size);
        let whole = format!("{:?}", parso_http::request(&head).unwrap().value().unwrap().0);
        let got = parso_http::buffered(Trickle(&head)).next(|b| Ok(parso_http::request(b)?.map(|r| format!("{r:?}"))));
        assert_eq!(got.unwrap(), Some(whole));
    });
}


/// A trailer section of 4, 16 and 64 KiB, handed to `Chunked` a byte
/// more a call, is lexed once, when its empty line has come.
#[test]
fn chunk_trailers_a_byte_at_a_time() {
    use parso_http::{ChunkLimits, Chunked, HeadLimits, Piece, Prefix};
    linear("chunk trailers a byte at a time", 4 << 10, |size| {
        let mut body = b"0\r\n".to_vec();
        for i in 0..size / 64 {
            body.extend(format!("X-{i:05}: {}\r\n", "v".repeat(64 - 11)).bytes());
        }
        body.extend(b"\r\n");
        let trailers = HeadLimits { headers: 1 << 20, head: 1 << 20, ..HeadLimits::DEFAULT };
        let mut chunked = Chunked::with_limits(ChunkLimits { trailers, ..ChunkLimits::DEFAULT });
        let mut end = 1;
        let got = loop {
            match chunked.read(&body[..end]).unwrap() {
                Prefix::Value(Piece::End { trailers, .. }, took) => break (trailers.len(), took),
                Prefix::Value(..) => unreachable!("a last chunk"),
                Prefix::Needed(_) => end += 1,
            }
        };
        assert_eq!(got, (size / 64, body.len()));
    });
}

/// A CBOR array of no count, of 5k, 20k and 80k items, a byte a read,
/// is read once by `parso_cbor::buffered`; a MessagePack array of as
/// many arrays of one, by `parso_msgpack::buffered`.
#[test]
fn a_cbor_indefinite_array_a_byte_at_a_time() {
    linear("a cbor indefinite array a byte at a time", 5_000, |items| {
        let mut bytes = vec![0x9f];
        bytes.extend(std::iter::repeat_n(0x01, items));
        bytes.push(0xff);
        let got = parso_cbor::buffered(Trickle(&bytes))
            .next(|b| Ok(parso_cbor::read_prefix::<parso_cbor::Value>(b)?.map(|v| matches!(v, parso_cbor::Value::Array(a) if a.len() == items))));
        assert_eq!(got.unwrap(), Some(true));
    });
    linear("a msgpack array of arrays a byte at a time", 5_000, |items| {
        let mut bytes = vec![0xdd];
        bytes.extend((items as u32).to_be_bytes());
        bytes.extend(std::iter::repeat_n([0x91, 0x01], items).flatten());
        let got = parso_msgpack::buffered(Trickle(&bytes)).next(|b| Ok(parso_msgpack::read_prefix::<parso_msgpack::Value>(b)?.map(|_| ())));
        assert_eq!(got.unwrap(), Some(()));
    });
}

/// `s → a^k Id` with `a → ε | ε` has 2^k trees of `Id`: the ambiguity
/// check asks for two of them, not all, and the build is refused.
#[test]
fn an_ambiguous_description_is_refused_for_two_trees() {
    use parso_dsl::{handle::Handle, text};
    linear("an ambiguous description", 2, |k| {
        let src = format!(
            "g {{ ws = [' ']; Id = ['a'..='z']+; start s; rule s {{ {}Id = \"s\" }} rule a {{ = \"x\", = \"y\" }} }}",
            "a ".repeat(k)
        );
        assert!(Handle::build(&text::parser(&src).unwrap()).is_err(), "k = {k}");
    });
}

#[test]
fn json_unknown_variant_name() {
    #[derive(parso_json::ReadJson, Debug)]
    enum Shape {
        Circle,
        Square,
    }
    linear("json unknown variant name", 100_000, |n| {
        let doc = format!("\"{}\"", "x".repeat(n));
        assert!(parso_json::read::<Shape>(&doc).is_err());
    });
    let _one = ONE.lock();
    let doc = format!("\"{}\"", "x".repeat(1_600_000));
    let (_, _, peak) = cost(&mut || assert!(parso_json::read::<Shape>(&doc).is_err()));
    // The reader's token buffers are reserved by the input's length, and
    // the name is held twice; the edit table once took ~90x.
    assert!(peak as u64 <= 8 * doc.len() as u64, "peak {peak} for a {}-byte name", doc.len());
}

/// The compiled scan of a token that must end in `/` after names and
/// dots, beside names and a dot: in `x.a.a…` each name's walk reads to
/// the end and backs up, and a backup that far is handed to the
/// interpreter, which learns from it, so the walks are as long as the
/// input once.
#[test]
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn jit_scan_backup() {
    use parso_core::ir_walk::Backend;
    use parso_core::lex::Lexer;
    use parso_core::re::Re;
    // Under the lock, so its work is not counted to another test's run:
    // the compilation's temporaries, freed while another test measures,
    // left that test's baseline high and its peak a clean zero.
    let scan = {
        let _one = ONE.lock();
        let name = Re::set('a'..='z').plus();
        let path = Re::set(('a'..='z').chain(['.'])).plus().concat(Re::sym('/'));
        let ir = parso_core::ir::LexIr::of_text(&Lexer::new(' ', Re::sym(' '), vec![name, Re::sym('.'), path]).unwrap()).unwrap();
        parso_jit_cranelift::Cranelift::new().scan(&std::sync::Arc::new(ir), &[false; 3]).unwrap()
    };
    linear("jit scan backup", 4_000, |n| {
        let text = format!("x{}", ".a".repeat(n));
        let (mut kinds, mut spans) = (Vec::new(), Vec::new());
        scan.scan(&text, &mut kinds, &mut spans).unwrap();
        assert_eq!(kinds.len(), 2 * n + 1);
    });
}
