//! Rung J1 of the IR plan: the merged automaton of a lexer built while a
//! program runs, walked with each state's way past it (`accel.rs`),
//! beside the engine a handle has today and the scanner the macros emit.
//!
//! `accel [PASSES]`: for JSON, TOML, XML and Nix, the states of each
//! sort; every variant held to the engine's tokens on every document;
//! then instructions a byte, the least of PASSES (default 5), lower
//! being better: the engine to its vector of spans, the handle's `lex`,
//! the probe with nothing on, then with needles, loops, final states,
//! needles over UTF-8, the search kernel, a byte looked at before it,
//! loops by a range and paths added one after another, and the emitted
//! scanner.
//! `accel PASSES jit` is the handles' parts and scans alone, the
//! probes left out; `accel PASSES refused` what a refused input costs a
//! handle.
//! `accel PASSES derived` is rung J2 alone: JSON's scanner written by
//! hand as it would be printed from the rows, beside the emitted one.
//! `LAB_MBS=1` prints MB/s by the least time instead, `LAB_CYC=1` cycles
//! a byte on a performance core.

use std::hint::black_box;
use std::path::Path;
use std::time::Instant;

use parso_core::ir::{LexIr, Tables};
use parso_core::lex::Spanned;
use parso_dsl::handle::Handle;
use parso_dsl::lexer::{Built, Lexer};
use parso_dsl::parser::{Tokens, split};
use parso_dsl::text;
use parso_plan_lab::accel::{Accel, Moded, Opts};
use parso_plan_lab::counters::{prefer_p_core, retired};

enum Probe {
    Plain(Accel),
    Moded(Moded),
}

/// One mode's automaton, as the IR holds it: the merged product, which
/// is what a lexer within the cap of states has.
fn automaton(ir: &LexIr, mode: usize) -> &parso_core::ir::Automaton {
    match ir.mode(mode).tables() {
        Tables::Merged(one) => one,
        Tables::Apart(_) => panic!("mode {mode} is past the cap of states"),
    }
}

impl Probe {
    fn new(lexer: &Lexer, opts: Opts) -> Probe {
        let lowered = lexer.lower().unwrap();
        let ascii = |chars: Vec<char>| chars.into_iter().map(|c| u8::try_from(c).expect("whitespace is ASCII")).collect::<Vec<u8>>();
        let built = lowered.build().unwrap();
        if let Built::Plain(plain) = built {
            let ir = LexIr::of_text(&plain.checked).expect("has an IR");
            return Probe::Plain(Accel::new(automaton(&ir, 0), &ascii(plain.ws_chars), opts));
        }
        let Built::Moded(moded) = built else { unreachable!() };
        let ir = LexIr::of_modes(&moded.checked).expect("has an IR");
        let mut modes = Vec::new();
        for (at, mode) in lowered.modes.iter().enumerate() {
            let ws = mode.ws.as_ref().map(|ws| ws.ws_chars().unwrap());
            let m = ir.mode(at);
            let kind_map: Vec<usize> = (0..m.kinds()).map(|local| m.flat_kind(local)).collect();
            let then: Vec<_> = kind_map.iter().map(|&flat| ir.then_in(at, flat)).collect();
            modes.push((Accel::new(automaton(&ir, at), &ascii(ws.unwrap_or_default()), opts), kind_map, then));
        }
        Probe::Moded(Moded { modes })
    }

    fn census(&self) -> [usize; 5] {
        match self {
            Probe::Plain(accel) => accel.census,
            Probe::Moded(moded) => moded.modes.iter().fold([0; 5], |sum, (accel, _, _)| std::array::from_fn(|i| sum[i] + accel.census[i])),
        }
    }

    #[inline(always)]
    fn lex(&self, bytes: &[u8], sink: impl FnMut(usize, usize, usize)) -> Option<usize> {
        match self {
            Probe::Plain(accel) => accel.lex(bytes, sink).ok().map(|()| 0),
            Probe::Moded(moded) => moded.lex(bytes, sink).ok(),
        }
    }

    /// The kinds and the spans, as a handle keeps them.
    fn scan(&self, doc: &str) -> usize {
        let mut kinds: Vec<u32> = Vec::with_capacity(doc.len() / 8 + 1);
        let mut spans: Vec<(u32, u32)> = Vec::with_capacity(doc.len() / 8 + 1);
        self.lex(doc.as_bytes(), |kind, from, to| {
            kinds.push(kind as u32);
            spans.push((from as u32, to as u32));
        });
        black_box(&spans);
        kinds.len()
    }

    fn tokens(&self, doc: &str) -> Option<(Vec<Spanned>, usize)> {
        let mut out = Vec::new();
        let open = self.lex(doc.as_bytes(), |kind, start, end| out.push(Spanned { kind, start, len: end - start }))?;
        Some((out, open))
    }
}

/// The engine a handle has today, the IR, to its vector of spans.
fn engine(lexer: &Lexer) -> Box<dyn Fn(&str) -> Option<(Vec<Spanned>, usize)>> {
    let lowered = lexer.lower().unwrap();
    let ir = lowered.ir().unwrap().unwrap();
    Box::new(move |doc| ir.spans_open(doc).ok())
}

fn files(dir: &str, ext: &[&str]) -> Vec<(String, String)> {
    fn walk(dir: &Path, ext: &[&str], out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            match path.is_dir() {
                true => walk(&path, ext, out),
                false if ext.iter().any(|ext| path.to_string_lossy().ends_with(ext)) => out.push(path),
                false => {}
            }
        }
    }
    let mut found = Vec::new();
    walk(&Path::new(env!("CARGO_MANIFEST_DIR")).join("corpora").join(dir), ext, &mut found);
    found.sort();
    found.into_iter().filter_map(|path| Some((path.file_name()?.to_string_lossy().into_owned(), std::fs::read_to_string(&path).ok()?))).collect()
}

/// Instructions a byte of `run` over `docs`, the least of `passes`; or
/// MB/s by the least time (`mode` 1); or cycles a byte, the least of the
/// passes a performance core did all of, 0 where none was (`mode` 2).
fn cost(passes: usize, mode: u8, docs: &[&str], run: &dyn Fn(&str) -> usize) -> f64 {
    let bytes: usize = docs.iter().map(|doc| doc.len()).sum();
    let once = || {
        for doc in docs {
            black_box(run(doc));
        }
    };
    once();
    match mode {
        2 => {
            let runs: Vec<[u64; 4]> = (0..passes)
                .map(|_| {
                    let before = retired();
                    once();
                    let after = retired();
                    std::array::from_fn(|i| after[i] - before[i])
                })
                .collect();
            runs.iter().filter(|r| r[2] as f64 >= 0.999 * r[0] as f64).map(|r| r[1]).min().map_or(0.0, |cycles| cycles as f64 / bytes as f64)
        }
        1 => {
            let least = (0..passes)
                .map(|_| {
                    let start = Instant::now();
                    once();
                    start.elapsed().as_secs_f64()
                })
                .fold(f64::INFINITY, f64::min);
            bytes as f64 / 1e6 / least
        }
        _ => {
            let least = (0..passes)
                .map(|_| {
                    let before = retired()[0];
                    once();
                    retired()[0] - before
                })
                .min()
                .expect("a pass");
            least as f64 / bytes as f64
        }
    }
}

const NONE: Opts = Opts { trim: false, needles: false, loops: false, paths: false, finals: false, utf8: false, kernel: false, lead: false, range: false };
const STEPS: [(&str, Opts); 9] = [
    ("bare", NONE),
    ("+needles", Opts { trim: true, needles: true, ..NONE }),
    ("+loops", Opts { trim: true, needles: true, loops: true, ..NONE }),
    ("+finals", Opts { trim: true, needles: true, loops: true, finals: true, ..NONE }),
    ("+utf8", Opts { trim: true, needles: true, loops: true, finals: true, utf8: true, ..NONE }),
    ("+kernel", Opts { paths: false, lead: false, range: false, ..Opts::ALL }),
    ("+lead", Opts { paths: false, range: false, ..Opts::ALL }),
    ("+range", Opts { paths: false, ..Opts::ALL }),
    ("+paths", Opts::ALL),
];

fn rows(name: &str, lexer: &Lexer, handle: &Handle, emitted: &dyn Fn(&str) -> usize, docs: &[(String, Vec<&str>)], passes: usize, mode: u8) {
    let probes: Vec<Probe> = STEPS.iter().map(|(_, opts)| Probe::new(lexer, *opts)).collect();
    let [plain, needles, loops, paths, finals] = probes.last().expect("a step").census();
    println!("\n{name}: states plain {plain}, needles {needles}, loops {loops}, paths {paths}, final {finals}");
    let engine = engine(lexer);
    let (mut held, mut taken) = (0, 0);
    for (_, docs) in docs {
        for doc in docs {
            let want = engine(doc);
            taken += usize::from(want.is_some());
            for (probe, (step, _)) in probes.iter().zip(STEPS) {
                assert!(probe.tokens(doc) == want, "{name} {step}: the probe's tokens are not the engine's");
                held += 1;
            }
        }
    }
    println!("{held} runs of the probe held to the engine's tokens, {taken} documents lexed of {}", held / STEPS.len());
    print!("{:24} {:>8} {:>8}", "", "engine", "handle");
    for (step, _) in STEPS {
        print!(" {step:>8}");
    }
    println!(" {:>8}", "emitted");
    for (doc, docs) in docs {
        let figure = |run: &dyn Fn(&str) -> usize| cost(passes, mode, docs, run);
        print!("{doc:24} {:8.2} {:8.2}", figure(&|doc| engine(doc).map_or(0, |(tokens, _)| tokens.len())), figure(&|doc| handle.lex(doc).map_or(0, |scan| scan.kinds.len())));
        for probe in &probes {
            print!(" {:8.2}", figure(&|doc| probe.scan(doc)));
        }
        println!(" {:8.2}", figure(emitted));
    }
}

/// A handle's `parse` by its parts: the tokens, the walk of the tables
/// over them, and the rest, which is the fold to the tree; beside the
/// emitted scanner and the emitted walk.
struct LegacyCranelift(parso_jit_cranelift::Cranelift);

impl parso_core::ir_walk::Backend for LegacyCranelift {
    fn walk(&self, ir: &parso_core::ir_walk::ParseIr, col_of: &[u32]) -> Result<std::sync::Arc<dyn parso_core::ir_walk::CompiledWalk>, parso_core::ir_walk::Declined> {
        self.0.walk(ir, col_of)
    }

    fn scan(&self, ir: &std::sync::Arc<parso_core::ir::LexIr>, ignored: &[bool]) -> Result<std::sync::Arc<dyn parso_core::ir::CompiledScan>, parso_core::ir_walk::Declined> {
        self.0.scan(ir, ignored)
    }
}

fn parts(name: &str, handle: &Handle, emitted: [&dyn Fn(&str) -> usize; 2], docs: &[(String, Vec<&str>)], passes: usize, mode: u8) {
    // The same handle walked by code: the Cranelift back end (WalkIr) and
    // legacy ParseIr table walk for apples-to-apples comparison.
    let started_lr = std::time::Instant::now();
    let by_lr = handle.with_backend(std::sync::Arc::new(LegacyCranelift(parso_jit_cranelift::Cranelift::new())));
    let lr_ms = started_lr.elapsed().as_secs_f64() * 1e3;
    let started = std::time::Instant::now();
    let by_code = handle.with_backend(std::sync::Arc::new(parso_jit_cranelift::Cranelift::new()));
    println!(
        "\n{name}: {} kinds, compiled in {:.1} ms (WalkIr) vs {:.1} ms (ParseIr){}",
        handle.kinds().len(),
        started.elapsed().as_secs_f64() * 1e3,
        lr_ms,
        by_code.declined().map_or(String::new(), |why| format!(" (declined: {why})"))
    );
    if std::env::var_os("LAB_COMPILE").is_some() {
        return;
    }
    println!("{name}: a handle's parse by its parts\n{:24} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8}", "", "lex", "jit lex", "walk", "lr walk", "wir walk", "fold", "parse", "jit all", "emit lex", "emit all", "tok/byte", "red/tok");
    for (doc, docs) in docs {
        let figure = |run: &dyn Fn(&str) -> usize| cost(passes, mode, docs, run);
        // The documents come in their order, pass after pass.
        let scans: Vec<parso_dsl::handle::Scan> = docs.iter().map(|doc| handle.lex(doc).unwrap()).collect();
        let next = std::cell::Cell::new(0);
        let lex = figure(&|doc| handle.lex(doc).map_or(0, |scan| scan.kinds.len()));
        let jit_lex = figure(&|doc| by_code.lex(doc).map_or(0, |scan| scan.kinds.len()));
        let walk = figure(&|doc| {
            let scan = &scans[next.get() % scans.len()];
            next.set(next.get() + 1);
            assert!(std::ptr::eq(docs[(next.get() - 1) % docs.len()], doc), "the documents in their order");
            let mut tape = Vec::new();
            handle.parse_kinds(&scan.kinds, &mut tape).map_or(0, |()| tape.len())
        });
        let lr_walk = figure(&|_| {
            let scan = &scans[next.get() % scans.len()];
            next.set(next.get() + 1);
            let mut tape = Vec::new();
            by_lr.parse_kinds(&scan.kinds, &mut tape).map_or(0, |()| tape.len())
        });
        let jit_walk = figure(&|_| {
            let scan = &scans[next.get() % scans.len()];
            next.set(next.get() + 1);
            let mut tape = Vec::new();
            by_code.parse_kinds(&scan.kinds, &mut tape).map_or(0, |()| tape.len())
        });
        let parse = figure(&|doc| handle.parse(doc).map_or(0, |tree| tree.tape().len()));
        let jit_parse = figure(&|doc| by_code.parse(doc).map_or(0, |tree| tree.tape().len()));
        // What the walk has to do: the tokens a byte, the reductions a token.
        let bytes: usize = docs.iter().map(|doc| doc.len()).sum();
        let tokens: usize = scans.iter().map(|scan| scan.kinds.len()).sum();
        let reductions: usize = scans.iter().map(|scan| {
            let mut tape = Vec::new();
            handle.parse_kinds(&scan.kinds, &mut tape).map_or(0, |()| tape.len())
        }).sum();
        println!("{doc:24} {lex:8.2} {jit_lex:8.2} {walk:8.2} {lr_walk:8.2} {jit_walk:8.2} {:8.2} {parse:8.2} {jit_parse:8.2} {:8.2} {:8.2} {:8.2} {:8.2}", if mode == 1 { 0.0 } else { parse - lex - walk }, figure(emitted[0]), figure(emitted[1]), tokens as f64 / bytes as f64, reductions as f64 / tokens.max(1) as f64);
    }
}

/// A handle's lexer by the interpreter and compiled, beside the emitted
/// scanner: for a format whose handle is not measured by its parts.
fn scans(name: &str, handle: &Handle, emitted: &dyn Fn(&str) -> usize, docs: &[(String, Vec<&str>)], passes: usize, mode: u8) {
    let started = std::time::Instant::now();
    let by_code = handle.with_backend(std::sync::Arc::new(parso_jit_cranelift::Cranelift::new()));
    println!("\n{name}: {} kinds, the scan and the walk compiled in {:.1} ms{}", handle.kinds().len(), started.elapsed().as_secs_f64() * 1e3, by_code.declined().map_or(String::new(), |why| format!(" (declined: {why})")));
    if std::env::var_os("LAB_COMPILE").is_some() {
        return;
    }
    println!("{:24} {:>8} {:>8} {:>8}", "", "lex", "jit lex", "emit lex");
    for (doc, docs) in docs {
        let figure = |run: &dyn Fn(&str) -> usize| cost(passes, mode, docs, run);
        println!("{doc:24} {:8.2} {:8.2} {:8.2}", figure(&|doc| handle.lex(doc).map_or(0, |scan| scan.kinds.len())), figure(&|doc| by_code.lex(doc).map_or(0, |scan| scan.kinds.len())), figure(emitted));
    }
}

/// What a refused input costs a handle: each document whole, then with
/// a byte no token is put in front of the token `mark` nearest 90% of
/// it, then with that token doubled, which the grammar refuses there;
/// by the interpreter and compiled, a byte of the document.
fn refused(name: &str, handle: &Handle, mark: &str, docs: &[(String, Vec<&str>)], passes: usize, mode: u8) {
    let by_code = handle.with_backend(std::sync::Arc::new(parso_jit_cranelift::Cranelift::new()));
    println!("\n{name}: a refused input, a byte of the document{}", by_code.declined().map_or(String::new(), |why| format!(" (declined: {why})")));
    println!("{:24} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8}", "", "taken", "by lex", "by walk", "jit", "jit lex", "jit walk");
    for (doc, docs) in docs {
        // The documents that have the mark, and each damaged the two ways.
        let mut variants: [Vec<String>; 3] = Default::default();
        for doc in docs {
            let Ok(scan) = handle.lex(doc) else { continue };
            let marks: Vec<usize> = scan.spans.iter().filter(|(from, to)| &doc[*from as usize..*to as usize] == mark).map(|(from, _)| *from as usize).collect();
            let Some(at) = marks.iter().min_by_key(|at| at.abs_diff(doc.len() * 9 / 10)) else { continue };
            let (lex, walk) = (format!("{}\u{1}{}", &doc[..*at], &doc[*at..]), format!("{}{mark}{}", &doc[..*at], &doc[*at..]));
            // A mark inside a string's text, say, is passed by.
            if handle.lex(&lex).is_ok() || handle.lex(&walk).is_err() || handle.parse(&walk).is_ok() || handle.parse(doc).is_err() {
                continue;
            }
            variants[0].push(doc.to_string());
            variants[1].push(lex);
            variants[2].push(walk);
        }
        let figures: Vec<f64> = [handle, &by_code]
            .iter()
            .flat_map(|handle| {
                variants.iter().enumerate().map(move |(at, docs)| {
                    let docs: Vec<&str> = docs.iter().map(String::as_str).collect();
                    for doc in &docs {
                        let lexed = handle.lex(doc).is_ok();
                        assert_eq!((lexed, handle.parse(doc).is_ok()), [(true, true), (false, false), (true, false)][at], "{name}");
                    }
                    cost(passes, mode, &docs, &|doc| handle.parse(doc).map_or_else(|e| e.offset().unwrap_or(0), |tree| tree.tape().len()))
                })
            })
            .collect();
        println!("{doc:24} {} ({} documents)", figures.iter().map(|f| format!("{f:8.2}")).collect::<Vec<_>>().join(" "), variants[0].len());
    }
}

/// Rung J2: JSON's scanner written as it would be printed from the rows
/// (`derived.rs`), held to the emitted scanner on every document and on
/// every document cut short, then beside it by instructions and by
/// cycles a byte.
fn derived(docs: &[(String, String)], passes: usize) {
    use parso_json::grammar::json::token as jsontoken;
    use parso_plan_lab::derived;
    let agree = |doc: &str| match (derived::structural(doc), jsontoken::structural(doc)) {
        (Ok((spans, kinds)), Ok(scan)) => assert!(spans == scan.spans && kinds == scan.kinds, "the tokens differ"),
        (Err(at), Err(e)) => assert!(at == e.offset, "refused at {at} and at {}", e.offset),
        (ours, theirs) => panic!("one takes it and one does not: {} {}", ours.is_ok(), theirs.is_ok()),
    };
    let (mut cut, mut seed) = (0, 0x9E37_79B9_7F4A_7C15u64);
    for (_, doc) in docs {
        agree(doc);
        for _ in 0..400 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let mut at = (seed % doc.len() as u64) as usize;
            while !doc.is_char_boundary(at) {
                at -= 1;
            }
            agree(&doc[..at]);
            cut += 1;
        }
    }
    println!("\njson, Rust written from the rows: held to the emitted scanner on {} documents and {cut} cut short", docs.len());
    println!("{:24} {:>8} {:>8} {:>7} {:>8} {:>8} {:>7}", "", "ins", "emitted", "", "cycles", "emitted", "");
    for (name, doc) in docs {
        let docs = [doc.as_str()];
        let ours = |doc: &str| derived::structural(doc).map_or(0, |(_, kinds)| kinds.len());
        let theirs = |doc: &str| jsontoken::structural(doc).map_or(0, |scan| scan.kinds.len());
        let (a, b) = (cost(passes, 0, &docs, &ours), cost(passes, 0, &docs, &theirs));
        let (c, d) = (cost(passes, 2, &docs, &ours), cost(passes, 2, &docs, &theirs));
        println!("{name:24} {a:8.2} {b:8.2} {:+6.1}% {c:8.2} {d:8.2} {:+6.1}%", (a / b - 1.0) * 100.0, (c / d - 1.0) * 100.0);
    }
}

fn main() {
    prefer_p_core();
    let passes = std::env::args().nth(1).and_then(|passes| passes.parse().ok()).unwrap_or(5);
    let mode = if std::env::var_os("LAB_MBS").is_some() { 1 } else if std::env::var_os("LAB_CYC").is_some() { 2 } else { 0 };
    println!("{}", ["instructions a byte, less is better", "MB/s, more is better", "cycles a byte on a performance core, less is better"][mode as usize]);
    if std::env::args().nth(2).as_deref() == Some("derived") {
        return derived(&files("json", &[".json"]), passes);
    }
    fn each(docs: &[(String, String)]) -> Vec<(String, Vec<&str>)> {
        docs.iter().map(|(name, doc)| (name.clone(), vec![doc.as_str()])).collect()
    }
    // `accel PASSES jit`: the back ends' tables alone, no probe.
    let probes = std::env::args().nth(2).as_deref() != Some("jit");
    if std::env::args().nth(2).as_deref() == Some("refused") {
        use parso_json::grammar::json;
        let handle = Handle::build(&text::parser(json::DSL).unwrap()).unwrap();
        refused("json", &handle, ",", &each(&files("json", &[".json"])), passes, mode);
        let handle = Handle::build(&text::parser(parso_nix::grammar::nix::DSL).unwrap()).unwrap();
        let docs = files("nix", &[".nix"]);
        let all = [(format!("nix, {} files", docs.len()), docs.iter().map(|(_, doc)| doc.as_str()).collect::<Vec<_>>())];
        return refused("nix", &handle, ";", &all, passes, mode);
    }
    {
        use parso_json::grammar::json::{self, grammar as json_grammar, token as jsontoken};
        let parser = text::parser(json::DSL).unwrap();
        let parso_dsl::parser::Tokens::Text(lexer) = parser.tokens.clone() else { unreachable!() };
        let handle = Handle::build(&parser).unwrap();
        let docs = files("json", &[".json"]);
        if probes { rows("json", &lexer, &handle, &|doc| jsontoken::structural(doc).map_or(0, |scan| scan.kinds.len()), &each(&docs), passes, mode); }
        let whole = |doc: &str| {
            let scan = jsontoken::structural(doc).unwrap();
            let mut tape = Vec::new();
            json_grammar::parse_kinds(&scan.kinds, &mut tape).map_or(0, |()| tape.len())
        };
        parts("json", &handle, [&|doc| jsontoken::structural(doc).map_or(0, |scan| scan.kinds.len()), &whole], &each(&docs), passes, mode);
    }
    {
        use parso_toml::grammar::toml::{self, token as tomllex};
        let parser = text::parser(toml::DSL).unwrap();
        let parso_dsl::parser::Tokens::Text(lexer) = parser.tokens.clone() else { unreachable!() };
        let handle = Handle::build(&parser).unwrap();
        let lock = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock")).unwrap();
        let docs = [("Cargo.lock".to_string(), lock)];
        if probes { rows("toml", &lexer, &handle, &|doc| tomllex::structural_open(doc).map_or(0, |(scan, _)| scan.kinds.len()), &each(&docs), passes, mode); }
        scans("toml", &handle, &|doc| tomllex::structural_open(doc).map_or(0, |(scan, _)| scan.kinds.len()), &each(&docs), passes, mode);
    }
    {
        use parso_xml::grammar::xml::{self, grammar as xml_grammar, token as xmllex};
        let parser = text::parser(xml::DSL).unwrap();
        let parso_dsl::parser::Tokens::Text(lexer) = parser.tokens.clone() else { unreachable!() };
        let handle = Handle::build(&parser).unwrap();
        let docs = files("xml", &[".xml", ".svg", ".plist", ".fodt"]);
        if probes { rows("xml", &lexer, &handle, &|doc| xmllex::structural(doc).map_or(0, |scan| scan.kinds.len()), &each(&docs), passes, mode); }
        parts("xml", &handle, [&|doc| xmllex::structural(doc).map_or(0, |scan| scan.kinds.len()), &|doc| {
            let scan = xmllex::structural(doc).unwrap();
            let mut tape = Vec::new();
            xml_grammar::parse_kinds(&scan.kinds, &mut tape).map_or(0, |()| tape.len())
        }], &each(&docs), passes, mode);
    }
    {
        use parso_nix::grammar::nix::{self, token};
        let parser = text::parser(nix::DSL).unwrap();
        let Tokens::Text(lexer) = split(&parser).unwrap().tokens else { unreachable!("Nix is text") };
        let handle = Handle::build(&parser).unwrap();
        let docs = files("nix", &[".nix"]);
        if !docs.is_empty() {
            let all = [(format!("nix, {} files", docs.len()), docs.iter().map(|(_, doc)| doc.as_str()).collect::<Vec<_>>())];
            if probes { rows("nix", &lexer, &handle, &|doc| token::structural_open(doc).map_or(0, |(scan, _)| scan.kinds.len()), &all, passes, mode); }
            parts("nix", &handle, [&|doc| token::structural_open(doc).map_or(0, |(scan, _)| scan.kinds.len()), &|doc| {
                // The emitted scanner and the emitted walk, as JSON's column is.
                let (scan, _) = token::structural_open(doc).unwrap();
                let mut tape = Vec::new();
                nix::grammar::parse_kinds(&scan.kinds, &mut tape).map_or(0, |()| tape.len())
            }], &all, passes, mode);
        }
    }
}
