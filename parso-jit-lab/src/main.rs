//! Rung J8 of the IR plan, the spike: JSON's lexer and its grammar's
//! tables compiled by Cranelift, held to the interpreter and measured
//! beside it and beside the Rust the macros emit; Nix's compiled for
//! what compiling costs; `stress` for threads.
//!
//! `parso-jit-lab [PASSES]`, `parso-jit-lab stress [THREADS] [ROUNDS]`.
//! The corpora are `parso-plan-lab/corpora` of the checkout the crate is
//! in, or `PARSO_CORPORA`.

mod lexjit;
mod tables;
mod walkjit;

use lexjit::Jit;
use parso_core::ir::LexIr;
use parso_core::ir_walk::ParseIr;
use parso_core::modes::ModedLexError;
use parso_core::tape::Reduction;
use parso_dsl::handle::Handle;
use parso_dsl::parser::{Tokens, split};
use parso_dsl::text;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::Instant;
use tables::{Lex, Tables, Then};
use walkjit::Red;

unsafe extern "C" {
    fn pthread_set_qos_class_self_np(qos: u32, relative: i32) -> i32;
}

/// `rusage_info_v6`: what `libc` has, and after it how much of the work
/// was a performance core's.
#[repr(C)]
struct RusageV6 {
    v4: libc::rusage_info_v4,
    flags: u64,
    user_ptime: u64,
    system_ptime: u64,
    pinstructions: u64,
    pcycles: u64,
    rest: [u64; 16],
}

/// Instructions, cycles, and of each the part a performance core did.
fn retired() -> [u64; 4] {
    // SAFETY: the kernel fills a struct of the flavor asked for.
    unsafe {
        let mut info: RusageV6 = std::mem::zeroed();
        assert_eq!(libc::proc_pid_rusage(libc::getpid(), 6, (&raw mut info).cast()), 0);
        [info.v4.ri_instructions, info.v4.ri_cycles, info.pinstructions, info.pcycles]
    }
}

/// Instructions a byte, the least of the passes, and cycles a byte, the
/// least of the passes a performance core did all of.
fn cost(passes: usize, bytes: usize, run: &mut dyn FnMut()) -> (f64, f64) {
    run();
    let runs: Vec<[u64; 4]> = (0..passes)
        .map(|_| {
            let before = retired();
            run();
            let after = retired();
            std::array::from_fn(|i| after[i] - before[i])
        })
        .collect();
    let ins = runs.iter().map(|r| r[0]).min().unwrap() as f64 / bytes as f64;
    let cycles = runs.iter().filter(|r| r[2] as f64 >= 0.999 * r[0] as f64).map(|r| r[1]).min().map_or(0.0, |c| c as f64 / bytes as f64);
    (ins, cycles)
}

fn files(dir: &str, ext: &str) -> Vec<(String, String)> {
    fn walk(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            match path.is_dir() {
                true => walk(&path, ext, out),
                false if path.to_string_lossy().ends_with(ext) => out.push(path),
                false => {}
            }
        }
    }
    let root = std::env::var_os("PARSO_CORPORA").map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../parso-plan-lab/corpora"), PathBuf::from);
    let mut found = Vec::new();
    walk(&root.join(dir), ext, &mut found);
    found.sort();
    found.into_iter().filter_map(|path| Some((path.file_name()?.to_string_lossy().into_owned(), std::fs::read_to_string(&path).ok()?))).collect()
}

struct Xorshift(u64);

impl Xorshift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// The compiled scan of a document: its kinds and spans, or the byte no
/// token starts at.
fn scan(code: lexjit::Scan, doc: &[u8]) -> Result<(Vec<u8>, Vec<[u32; 2]>), usize> {
    let mut kinds: Vec<u8> = Vec::with_capacity(doc.len() + 1);
    let mut spans: Vec<[u32; 2]> = Vec::with_capacity(doc.len() + 1);
    // SAFETY: a token is a byte at least, so there are no more of them
    // than bytes, and the code writes one kind and one span a token.
    let got = unsafe { code.call(doc.as_ptr(), doc.len(), kinds.as_mut_ptr(), spans.as_mut_ptr().cast()) };
    if got < 0 {
        return Err(!got as usize);
    }
    // SAFETY: that many were written.
    unsafe {
        kinds.set_len(got as usize);
        spans.set_len(got as usize);
    }
    Ok((kinds, spans))
}

/// The interpreter's scan of a document, to the same vectors.
fn interpreted(ir: &LexIr, doc: &str) -> Result<(Vec<u8>, Vec<[u32; 2]>), usize> {
    let mut kinds: Vec<u8> = Vec::with_capacity(doc.len() + 1);
    let mut spans: Vec<[u32; 2]> = Vec::with_capacity(doc.len() + 1);
    match ir.lex_str(doc, |kind, from, to| {
        kinds.push(kind as u8);
        spans.push([from as u32, to as u32]);
    }) {
        Ok(_) => Ok((kinds, spans)),
        Err(ModedLexError::Stuck(e)) => Err(e.offset),
        Err(e) => panic!("{e:?}"),
    }
}

/// The compiled walk of kinds: its tape, or the token refused.
fn walk(code: walkjit::Walk, kinds: &[u32]) -> Result<Vec<Red>, usize> {
    let mut stack: Vec<u32> = Vec::with_capacity(kinds.len() + 64);
    let mut tape: Vec<Red> = Vec::with_capacity(kinds.len() * 4 + 64);
    // SAFETY: the code writes within the room it is told of.
    let got = unsafe { code(kinds.as_ptr(), kinds.len(), stack.as_mut_ptr(), stack.capacity(), tape.as_mut_ptr(), tape.capacity()) };
    assert_ne!(got, i64::MIN, "the stack or the tape was full");
    if got < 0 {
        return Err(!got as usize);
    }
    // SAFETY: that many were written.
    unsafe { tape.set_len(got as usize) };
    Ok(tape)
}

fn same(ours: &[Red], theirs: &[Reduction]) -> bool {
    ours.len() == theirs.len() && ours.iter().zip(theirs).all(|(a, b)| a.rule == b.rule as u32 && a.end == b.end)
}

fn json(passes: usize) {
    use parso_json::grammar::{json_grammar, jsontoken};
    let docs = files("json", ".json");
    assert!(!docs.is_empty(), "no corpora: set PARSO_CORPORA");
    let ir = &jsontoken::IR;
    let lex = Lex::of(ir);
    let tables = Tables::of(&text::lexer(jsontoken::DSL).unwrap(), &text::grammar(json_grammar::DSL).unwrap());
    let parse_ir = ParseIr::of(&tables.lr).unwrap();
    let mut jit = Jit::new(true);
    let begun = Instant::now();
    let scan_code = lexjit::scan(&mut jit, &lex.modes[0]);
    let (scan_time, scan_bytes) = (begun.elapsed(), jit.code);
    let begun = Instant::now();
    let walk_code = walkjit::walk(&mut jit, &tables);
    let (walk_time, walk_bytes) = (begun.elapsed(), jit.code - scan_bytes);
    println!(
        "json: the lexer, {} states, compiled in {:.2} ms to {} bytes; the walk, {} states, in {:.2} ms to {} bytes (the verifier on)",
        lex.modes[0].automaton.states() - 1,
        scan_time.as_secs_f64() * 1e3,
        scan_bytes,
        tables.states,
        walk_time.as_secs_f64() * 1e3,
        walk_bytes
    );

    // Held: the compiled scan to the interpreter's and the emitted one's,
    // the compiled walk to the interpreter's, whole and damaged.
    let mut rng = Xorshift(0x9E37_79B9_7F4A_7C15);
    let (mut cut, mut stuck, mut refused) = (0, 0, 0);
    for (name, doc) in &docs {
        let ours = scan(scan_code, doc.as_bytes()).unwrap_or_else(|at| panic!("{name}: stuck at {at}"));
        assert_eq!(Ok(&ours), interpreted(ir, doc).as_ref(), "{name}: the interpreter's tokens");
        let emitted = jsontoken::structural(doc).unwrap();
        assert!(ours.0 == emitted.kinds && ours.1.iter().zip(&emitted.spans).all(|(a, b)| (a[0], a[1]) == *b), "{name}: the emitted scanner's tokens");
        let kinds: Vec<u32> = ours.0.iter().map(|kind| *kind as u32).collect();
        let mut tape = Vec::new();
        parse_ir.walk(&kinds, &tables.col_of, &mut tape).unwrap();
        assert!(same(&walk(walk_code, &kinds).unwrap(), &tape), "{name}: the interpreter's tape");
        for _ in 0..400 {
            let mut at = rng.next() as usize % doc.len();
            while !doc.is_char_boundary(at) {
                at -= 1;
            }
            let part = &doc[..at];
            let (ours, theirs) = (scan(scan_code, part.as_bytes()), interpreted(ir, part));
            assert_eq!(ours, theirs, "{name} cut at {at}");
            cut += 1;
            stuck += usize::from(ours.is_err());
            // The kinds with one taken out, one said twice, or cut short.
            let mut bad = kinds.clone();
            let at = rng.next() as usize % bad.len();
            match rng.next() % 3 {
                0 => drop(bad.remove(at)),
                1 => bad.insert(at, bad[at]),
                _ => bad.truncate(at),
            }
            let mut tape = Vec::new();
            match (walk(walk_code, &bad), parse_ir.walk(&bad, &tables.col_of, &mut tape)) {
                (Ok(ours), Ok(())) => assert!(same(&ours, &tape), "{name}: a tape of damaged kinds"),
                (Err(ours), Err(theirs)) => {
                    assert_eq!(ours, theirs, "{name}: where damaged kinds are refused");
                    refused += 1;
                }
                (ours, theirs) => panic!("{name}: {:?} and {theirs:?}", ours.map(|tape| tape.len())),
            }
        }
    }
    println!("held on {} documents and {cut} cut short, {stuck} of them stuck, and {cut} damaged streams of kinds, {refused} refused", docs.len());

    println!("\njson, the lexer: instructions a byte, then cycles a byte on a performance core");
    println!("{:24} {:>8} {:>8} {:>8} {:>7}   {:>8} {:>8} {:>8} {:>7}", "", "interp", "jit", "emitted", "jit/em", "interp", "jit", "emitted", "jit/em");
    let mut walks = Vec::new();
    for (name, doc) in &docs {
        let a = cost(passes, doc.len(), &mut || drop(black_box(interpreted(ir, doc))));
        let b = cost(passes, doc.len(), &mut || drop(black_box(scan(scan_code, doc.as_bytes()))));
        let c = cost(passes, doc.len(), &mut || drop(black_box(jsontoken::structural(doc).map(|scan| scan.kinds.len()))));
        println!("{name:24} {:8.2} {:8.2} {:8.2} {:7.2}   {:8.2} {:8.2} {:8.2} {:7.2}", a.0, b.0, c.0, b.0 / c.0, a.1, b.1, c.1, b.1 / c.1);
        let emitted = jsontoken::structural(doc).unwrap();
        let kinds: Vec<u32> = emitted.kinds.iter().map(|kind| *kind as u32).collect();
        let a = cost(passes, doc.len(), &mut || {
            let mut tape = Vec::new();
            black_box(parse_ir.walk(&kinds, &tables.col_of, &mut tape).map(|()| tape.len())).unwrap();
        });
        let b = cost(passes, doc.len(), &mut || drop(black_box(walk(walk_code, &kinds))));
        let c = cost(passes, doc.len(), &mut || {
            let mut tape = Vec::new();
            black_box(json_grammar::parse_kinds(&emitted.kinds, &mut tape).map(|()| tape.len())).unwrap();
        });
        walks.push(format!("{name:24} {:8.2} {:8.2} {:8.2} {:7.2}   {:8.2} {:8.2} {:8.2} {:7.2}", a.0, b.0, c.0, b.0 / c.0, a.1, b.1, c.1, b.1 / c.1));
    }
    println!("\njson, the walk of the tables over a document's kinds: instructions a byte of the document, then cycles");
    println!("{:24} {:>8} {:>8} {:>8} {:>7}   {:>8} {:>8} {:>8} {:>7}", "", "interp", "jit", "emitted", "jit/em", "interp", "jit", "emitted", "jit/em");
    println!("{}", walks.join("\n"));
}

fn nix(passes: usize) {
    use parso_nix::grammar::nix;
    let parser = text::parser(nix::DSL).unwrap();
    let split = split(&parser).unwrap();
    let Tokens::Text(lexer) = &split.tokens else { panic!("a lexer of text") };
    let ir = lexer.lower().unwrap().ir().unwrap().unwrap();
    let lex = Lex::of(&ir);
    let tables = Tables::of(lexer, &split.grammar);
    let handle = Handle::build(&parser).unwrap();
    let parse_ir = ParseIr::of(&tables.lr).unwrap();
    println!("\nnix: what compiling costs, the least of {passes}");
    let mut kept = None;
    for verify in [true, false] {
        let (mut lexer_time, mut walk_time, mut sizes) = (f64::INFINITY, f64::INFINITY, (0, 0));
        for _ in 0..passes {
            let mut jit = Jit::new(verify);
            let begun = Instant::now();
            let tokens: Vec<lexjit::Token> = lex.modes.iter().map(|mode| lexjit::token(&mut jit, &mode.automaton)).collect();
            lexer_time = lexer_time.min(begun.elapsed().as_secs_f64());
            let lexer_bytes = jit.code;
            let begun = Instant::now();
            let walk_code = walkjit::walk(&mut jit, &tables);
            walk_time = walk_time.min(begun.elapsed().as_secs_f64());
            sizes = (lexer_bytes, jit.code - lexer_bytes);
            kept = Some((jit, tokens, walk_code));
        }
        println!(
            "  the verifier {}: the lexer, {} modes of {} states, {:.1} ms to {} bytes; the walk, {} states, {:.1} ms to {} bytes",
            if verify { "on" } else { "off" },
            lex.modes.len(),
            lex.modes.iter().map(|mode| mode.automaton.states() - 1).sum::<usize>(),
            lexer_time * 1e3,
            sizes.0,
            tables.states,
            walk_time * 1e3,
            sizes.1
        );
    }
    let (_jit, tokens, walk_code) = kept.unwrap();
    let begun = Instant::now();
    black_box(Handle::build(&parser).unwrap());
    println!("  beside: a handle of it, the checks, the automata and the tables, is built in {:.1} ms", begun.elapsed().as_secs_f64() * 1e3);

    // A lexer with modes: the compiled token of the mode on top, the
    // stack kept here.
    let compiled = |doc: &str, out: &mut Vec<(u32, u32, u32)>| -> Result<usize, usize> {
        let bytes = doc.as_bytes();
        let (mut stack, mut pos) = (vec![0usize], 0);
        loop {
            let mode = &lex.modes[*stack.last().unwrap()];
            while pos < bytes.len() && mode.ws[bytes[pos] as usize] {
                pos += 1;
            }
            if pos == bytes.len() {
                return Ok(stack.len() - 1);
            }
            // SAFETY: the code reads within the bytes it is told of.
            let got = unsafe { tokens[*stack.last().unwrap()](bytes.as_ptr(), bytes.len(), pos) };
            if got >> 32 == 0 {
                return Err(pos);
            }
            let (kind, end) = (mode.first_kind + (got >> 32) as usize - 1, got as u32 as usize);
            match lex.then[kind] {
                Then::Stay => {}
                Then::Push(mode) => stack.push(mode),
                Then::Goto(mode) => *stack.last_mut().unwrap() = mode,
                Then::Pop => {
                    if stack.len() == 1 {
                        return Err(pos);
                    }
                    stack.pop();
                }
            }
            out.push((kind as u32, pos as u32, end as u32));
            pos = end;
        }
    };
    let docs = files("nix", ".nix");
    if docs.is_empty() {
        return println!("  no corpus of nix: nothing held or measured");
    }
    assert!(lex.modes.iter().all(|mode| mode.gap.is_none()));
    let (mut lexed, mut parsed, mut all_kinds, mut bytes) = (0, 0, Vec::new(), 0);
    for (name, doc) in &docs {
        let (mut ours, mut theirs) = (Vec::new(), Vec::new());
        let ours_end = compiled(doc, &mut ours);
        let theirs_end = match ir.lex_str(doc, |kind, from, to| theirs.push((kind as u32, from as u32, to as u32))) {
            Ok(open) => Ok(open),
            Err(ModedLexError::Stuck(e)) => Err(e.offset),
            Err(ModedLexError::PopAtBase { offset }) => Err(offset),
            Err(e) => panic!("{e:?}"),
        };
        assert_eq!((ours_end, &ours), (theirs_end, &theirs), "{name}: the interpreter's tokens");
        lexed += usize::from(ours_end.is_ok());
        let Ok(scan) = handle.lex(doc) else { continue };
        let mut tape = Vec::new();
        match (walk(walk_code, &scan.kinds), handle.parse_kinds(&scan.kinds, &mut tape)) {
            (Ok(ours), Ok(())) => {
                assert!(same(&ours, &tape), "{name}: the handle's tape");
                parsed += 1;
                bytes += doc.len();
                all_kinds.push(scan.kinds);
            }
            (Err(ours), Err(theirs)) => assert_eq!(ours, theirs.pos, "{name}: where it is refused"),
            (ours, theirs) => panic!("{name}: {:?} and {:?}", ours.map(|tape| tape.len()), theirs.map_err(|e| e.pos)),
        }
    }
    println!("  held on {} files: {lexed} lexed as the interpreter lexes them, {parsed} walked to the handle's tape", docs.len());
    let total: usize = docs.iter().map(|(_, doc)| doc.len()).sum();
    let a = cost(passes, total, &mut || {
        for (_, doc) in &docs {
            let mut count = 0usize;
            black_box(ir.lex_str(doc, |_, _, _| count += 1).ok());
            black_box(count);
        }
    });
    let mut out = Vec::new();
    let b = cost(passes, total, &mut || {
        for (_, doc) in &docs {
            out.clear();
            black_box(compiled(doc, &mut out).ok());
        }
    });
    println!("  the lexer, a byte: interp {:.2} ins {:.2} cycles; jit, a call a token and the stack in Rust, {:.2} ins {:.2} cycles", a.0, a.1, b.0, b.1);
    let a = cost(passes, bytes, &mut || {
        for kinds in &all_kinds {
            let mut tape = Vec::new();
            black_box(parse_ir.walk(kinds, &tables.col_of, &mut tape).is_ok());
        }
    });
    let b = cost(passes, bytes, &mut || {
        for kinds in &all_kinds {
            black_box(walk(walk_code, kinds).is_ok());
        }
    });
    println!("  the walk, a byte of the files: interp {:.2} ins {:.2} cycles; jit {:.2} ins {:.2} cycles", a.0, a.1, b.0, b.1);
}

/// Threads that compile, run and free code while others run code
/// compiled before: the open report against `cranelift-jit` on Apple
/// silicon is of this.
fn stress(threads: usize, rounds: usize) {
    use parso_json::grammar::jsontoken;
    let lex = Lex::of(&jsontoken::IR);
    let doc = r#"{"a": [1, 2.5e3, "x\n", true, null], "b": {"c": "żółw"}}"#.repeat(64);
    let mut long = Jit::new(false);
    let long_code = lexjit::scan(&mut long, &lex.modes[0]);
    let want = scan(long_code, doc.as_bytes()).unwrap();
    let begun = Instant::now();
    std::thread::scope(|scope| {
        for thread in 0..threads {
            let (lex, doc, want) = (&lex, &doc, &want);
            scope.spawn(move || {
                for round in 0..rounds {
                    if thread % 2 == 0 {
                        // Compile, run, free.
                        let mut jit = Jit::new(false);
                        let code = lexjit::scan(&mut jit, &lex.modes[0]);
                        assert_eq!(scan(code, doc.as_bytes()).as_ref(), Ok(want), "thread {thread} round {round}");
                        // SAFETY: nothing of this module's code is running or kept.
                        unsafe { jit.module.free_memory() };
                    } else {
                        for _ in 0..50 {
                            assert_eq!(scan(long_code, doc.as_bytes()).as_ref(), Ok(want), "thread {thread} round {round}");
                        }
                    }
                }
            });
        }
    });
    println!("stress: {threads} threads, {rounds} rounds each, half compiling, running and freeing a lexer, half running one compiled before: held, {:.1} s", begun.elapsed().as_secs_f64());
}

fn main() {
    // SAFETY: asks the scheduler for a performance core.
    unsafe { pthread_set_qos_class_self_np(0x21, 0) };
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("stress") {
        let number = |at: usize, or: usize| args.get(at).and_then(|n| n.parse().ok()).unwrap_or(or);
        return stress(number(1, 8), number(2, 200));
    }
    let passes = args.first().and_then(|n| n.parse().ok()).unwrap_or(5);
    json(passes);
    nix(passes);
}
