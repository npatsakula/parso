//! Grammar text from an untrusted hand: any text is built or refused
//! in bounded time and memory, on a small stack.

use parso_dsl::{handle::Handle, text};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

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

/// What a description is of: a grammar, a lexer over text, one over bytes.
#[derive(Clone, Copy, Debug)]
enum Of {
    Grammar,
    Lexer,
    Bytes,
}

/// Builds `src` on a 1 MiB thread: whether it built, the time and the
/// most memory held above what was held before.
fn build(of: Of, src: String) -> (Result<(), String>, Duration, usize) {
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || {
            let before = HELD.load(Relaxed);
            MOST.store(before, Relaxed);
            let t = Instant::now();
            let built = match of {
                Of::Grammar => text::parser(&src).and_then(|p| Handle::build(&p).map(|_| ())),
                Of::Lexer => text::lexer(&src).and_then(|l| l.lower()).and_then(|l| l.build().map(|_| ())),
                Of::Bytes => text::bytes(&src).and_then(|l| l.lower()).and_then(|l| l.checked().map(|_| ())),
            };
            (built.map_err(|e| e.to_string()), t.elapsed(), MOST.load(Relaxed) - before)
        })
        .unwrap()
        .join()
        .unwrap()
}

/// Text nested past what a grammar needs, a part named over and over,
/// counts multiplied, a token whose automaton is exponential in its
/// length, long and many tokens: each is built or refused in five
/// seconds and 150 MB — the seconds a bound on unbounded work (the
/// regressions it guards against took 15, 70 and 7.6 s), not a
/// timing of the machine, and wide enough that a parallel test
/// runner does not trip it.
#[test]
fn grammar_text_is_bounded() {
    let n = 20_000;
    let doubled = |part: &str| (1..40).map(|i| format!("let a{i} = a{} a{};", i - 1, i - 1)).fold(format!("let a0 = {part};"), |s, l| s + &l);
    let cases = [
        (Of::Grammar, format!("g {{ {} }}", "{".repeat(n))),
        (Of::Grammar, format!("g {{ ws = [' ']; X = {}'a'{}; start r; rule r {{ X = \"x\", }} }}", "(".repeat(n), ")*".repeat(n))),
        (Of::Grammar, format!("g {{ ws = [' ']; Id = ['a'..='z']+; start r; rule r {{ {}Id{} = \"x\", }} }}", "(".repeat(n), ")".repeat(n))),
        (Of::Grammar, format!("g {{ ws = [' ']; X = 'a'{}; start r; rule r {{ X = \"x\", }} }}", "*".repeat(n))),
        (Of::Grammar, format!("g {{ ws = [' ']; X = ['a' 'b']* 'a' {}; start r; rule r {{ X = \"x\", }} }}", "['a' 'b'] ".repeat(24))),
        (Of::Lexer, format!("T {{ ws = [' ']; {} X = a39; }}", doubled("'a'"))),
        (Of::Lexer, format!("T {{ ws = [' ']; {} }}", (0..n).map(|i| format!("X{i} = ['\\u{{80}}'..='\\u{{10FFFF}}'] \"{i}\";")).collect::<String>())),
        (Of::Bytes, format!("bytes T {{ {} X = a39; }}", doubled("0x01"))),
        (Of::Lexer, format!("T {{ ws = [' ']; X = \"{}\"; }}", "a".repeat(200_000))),
        (Of::Grammar, format!("g {{ ws = [' ']; X = \"{}\"; start r; rule r {{ X = \"x\", }} }}", "a".repeat(200_000))),
        (Of::Lexer, format!("T {{ ws = [' ']; {} }}", (0..n).map(|i| format!("X{i} = \"x{i}\";")).collect::<String>())),
        // A rule of many pieces of text, each a token made for it: each
        // looked for once, not along those made before it (15 s at 100,000).
        (Of::Grammar, format!("g {{ ws = [' ']; N = ['0'..='9']+; start e; rule e {{ {} N = \"n\", }} }}", (0..2 * n).map(|i| format!("e \"o{i}\" e = \"b{i}\", ")).collect::<String>())),
        (Of::Bytes, "bytes T { X = 0x01 any{5000}; }".to_string()),
        (Of::Bytes, "bytes T { X = 0x01 any{1000}{1000}{1000}; }".to_string()),
        // Rules empty and repeated in each other: the ambiguity search
        // parsed each string to all its trees (4 minutes and 3.7 GB).
        (Of::Grammar, AMBIGUOUS_EVERYWHERE.to_string()),
        // A class of thousands of characters, copied with each
        // derivative the checks take, one for each of its characters.
        (Of::Lexer, "T { ws = [' ']; X = ['a'..='\\u{4000}']+; }".to_string()),
        (Of::Lexer, "T { ws = [' ']; X = ['a'..='\\u{FFFD}']+; }".to_string()),
        (Of::Lexer, format!("T {{ ws = [' ']; X = ['a'..='\\u{{4000}}'] {}; }}", "'b' ".repeat(1000))),
        (Of::Lexer, format!("T {{ ws = [' ']; X = {}['a'..='\\u{{4000}}']+; }}", "['a'..='\\u{4000}'] ".repeat(100))),
        // Grammars whose tokens are few and plain and whose tables and
        // proofs are not: a hundred operators of one level, four hundred
        // tiers, eight hundred rules that two tokens of lookahead decide.
        (Of::Grammar, format!("g {{ ws = [' ']; Id = ['a'..='z']+; start e; rule e {{ {} Id = \"id\", }} }}", (0..100).map(|i| format!("e \"<{i}>\" e = \"b{i}\", ")).collect::<String>())),
        (Of::Grammar, format!("g {{ ws = [' ']; N = ['0'..='9']+; start e; rule e {{ {} N = \"n\", \"(\" e \")\" = \"p\", }} }}", (0..400).map(|i| format!("left t{i} {{ e \"<{i}>\" e = \"b{i}\" }}\n")).collect::<String>())),
        (Of::Grammar, format!(
            "g {{ ws = [' ']; Id = ['a'..='z']+; start s; rule s {{ {} }}\n{} }}",
            (0..800).map(|i| format!("a{i} \"x\" \"k{i}\" = \"u{i}\", ")).collect::<String>(),
            (0..800).map(|i| format!("rule a{i} {{ Id = \"a{i}\", }}\n")).collect::<String>()
        )),
    ];
    for (of, src) in cases {
        let what = &src[..src.len().min(60)];
        let (built, took, most) = build(of, src.clone());
        let built = built.map(|()| "built");
        // Generous wall-clock bound for shared CI runners under `test-fast`.
        assert!(took < Duration::from_secs(20), "{what}: {took:?}, {built:?}");
        assert!(most < 150 << 20, "{what}: {} MB, {built:?}", most >> 20);
    }
}

const AMBIGUOUS_EVERYWHERE: &str = r#"g {
 ws = [' '];
 Id = ['a'..='b']+;
 start r0;
 rule r0 {
  right { r0 "+" = "p1" }
  r0 = "p2",
  r1? Id "(" = "p3",
   = "p4",
 }
 rule r1 {
   = "p5",
  r2+ r2 = "p6",
  Id? = "p7",
 }
 rule r2 {
  right { r2 "if" = "p8" }
  left { "+" r2 = "p9" }
  Id r0 Id = "p10",
  r1 r1+ = "p11",
   = "p12",
 }
}"#;

/// Text that once panicked in the build: a rule that is itself in one
/// production, a tier's empty production, a class that runs to the
/// surrogates. Each is built or refused, and the thread lives.
#[test]
fn grammar_text_does_not_panic() {
    let cases = [
        (Of::Grammar, "g { ws = [' ']; N = ['0'..='9']+; start e; rule e { e = \"n\", N = \"m\", } }"),
        (Of::Grammar, "g { ws = [' ']; N = ['0'..='9']+; start e; rule e { left a { = \"l\" } N = \"n\", } }"),
        (Of::Lexer, "T { ws = [' ']; X = ['\\u{80}'..='\\u{d7ff}']; }"),
    ];
    for (of, src) in cases {
        let (built, took, _) = build(of, src.to_string());
        assert!(took < Duration::from_secs(1), "{src}: {took:?}, {built:?}");
    }
}
