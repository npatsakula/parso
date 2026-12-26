//! JSON benchmarks: parso's reusable `Json` handle vs serde_json, plus a
//! per-stage breakdown (construction, lexing, parse, serialization) to
//! show where tuning should go. `json/small` includes the free-function
//! form to quantify what per-call construction costs.
//!
//! Run with `cargo bench --bench json` from `parso-json`.

use std::time::Duration;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use criterion::black_box;
use criterion::criterion_group;
use criterion::criterion_main;
use criterion::profiler::Profiler;
use criterion::Criterion;
use criterion::Throughput;
use parso_json::Json;
use parso_json::JsonTok;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

/// A typed mirror of the bench document's records: the common case,
/// where serde's derive writes fields directly and no Value tree is
/// ever built.
#[derive(Deserialize, Serialize)]
struct Entry {
    id: u64,
    name: String,
    tags: Vec<String>,
    active: bool,
    score: f64,
}

fn big_doc(entries: usize) -> String {
    use std::fmt::Write;
    let mut out = String::from("[");
    for i in 0..entries {
        if i > 0 {
            out.push(',');
        }
        write!(
            out,
            r#"{{"id": {i}, "name": "user{i}", "tags": ["a{i}", "b", "c"], "active": true, "score": {i}.25}}"#
        )
        .unwrap();
    }
    out.push(']');
    out
}

/// A small seeded generator, so random corpora are the same every run.
/// `big_doc` repeats one shape, which the branch predictor learns, so
/// verdicts need these too (docs/codegen-revision.md).
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
    fn ws(&mut self, out: &mut String) {
        for _ in 0..self.below(3) {
            out.push([' ', ' ', '\n', '\t'][self.below(4) as usize]);
        }
    }
    fn string(&mut self, out: &mut String, max: u64) {
        out.push('"');
        for _ in 0..self.below(max) {
            match self.below(32) {
                0 => out.push_str("\\\""),
                1 => out.push_str("\\n"),
                2 => out.push_str("\\u00e9"),
                3 => out.push('é'),
                _ => out.push(char::from(b'a' + self.below(26) as u8)),
            }
        }
        out.push('"');
    }
    fn number(&mut self, out: &mut String) {
        use std::fmt::Write;
        if self.below(4) == 0 {
            out.push('-');
        }
        let digits = 1 + self.below(9) as u32;
        write!(out, "{}", self.below(10u64.pow(digits))).unwrap();
        if self.below(2) == 0 {
            write!(out, ".{}", self.below(100_000)).unwrap();
        }
        if self.below(8) == 0 {
            write!(out, "e{}", self.below(20)).unwrap();
        }
    }
}

/// `big_doc`'s schema with unpredictable lengths, spacing and forms, so
/// the typed tiers can read it.
fn random_records(entries: usize, seed: u64) -> String {
    use std::fmt::Write;
    let mut r = Rng(seed);
    let mut out = String::from("[");
    for i in 0..entries {
        if i > 0 {
            out.push(',');
        }
        r.ws(&mut out);
        write!(out, r#"{{"id":"#).unwrap();
        r.ws(&mut out);
        write!(out, "{},", r.below(1 << 40)).unwrap();
        r.ws(&mut out);
        out.push_str(r#""name":"#);
        r.ws(&mut out);
        r.string(&mut out, 40);
        out.push(',');
        r.ws(&mut out);
        out.push_str(r#""tags":["#);
        for t in 0..r.below(6) {
            if t > 0 {
                out.push(',');
            }
            r.ws(&mut out);
            r.string(&mut out, 12);
        }
        out.push_str("],");
        r.ws(&mut out);
        out.push_str(if r.below(2) == 0 {
            r#""active":true,"#
        } else {
            r#""active":false,"#
        });
        r.ws(&mut out);
        out.push_str(r#""score":"#);
        r.ws(&mut out);
        r.number(&mut out);
        r.ws(&mut out);
        out.push('}');
    }
    out.push(']');
    out
}

/// Untyped JSON with random structure, for the tiers that take any
/// document.
fn random_value(r: &mut Rng, out: &mut String, depth: usize) {
    r.ws(out);
    match r.below(if depth >= 12 { 5 } else { 8 }) {
        0 => out.push_str("null"),
        1 => out.push_str(if r.below(2) == 0 { "true" } else { "false" }),
        2 | 3 => r.number(out),
        4 => r.string(out, 24),
        5 => {
            out.push('[');
            for i in 0..r.below(6) {
                if i > 0 {
                    out.push(',');
                }
                random_value(r, out, depth + 1);
            }
            out.push(']');
        }
        _ => {
            out.push('{');
            for i in 0..r.below(6) {
                if i > 0 {
                    out.push(',');
                }
                r.ws(out);
                r.string(out, 12);
                out.push(':');
                random_value(r, out, depth + 1);
            }
            out.push('}');
        }
    }
    r.ws(out);
}

fn random_json(bytes: usize, seed: u64) -> String {
    let mut r = Rng(seed);
    let mut out = String::with_capacity(bytes + 1024);
    out.push('[');
    let mut first = true;
    while out.len() < bytes {
        if !first {
            out.push(',');
        }
        first = false;
        random_value(&mut r, &mut out, 0);
    }
    out.push(']');
    out
}

const SMALL: &str = r#"{"a": 1, "b": [true, null], "c": "x"}"#;

/// Mask-compact prototype: pass one classifies every byte
/// branch-free (one table store per byte, zero data branches); pass
/// two walks the classifications — cache-hot, one byte per input
/// byte — applying string parity and emitting `(start, end)` pairs
/// with the same contract as the emitted structural scan. Measures
/// whether removing the dispatch branches pays for the second pass
/// over the bytes.
fn structural_masks(input: &str) -> Result<Vec<(u32, u32)>, parso_core::lex::LexError> {
    // 0 ws · 1 punct · 2 num start · 3 kw start · 4 quote ·
    // 5 backslash · 7 invalid (string bodies are decided by parity,
    // not classification)
    const C: [u8; 256] = {
        let mut t = [7u8; 256];
        t[b' ' as usize] = 0;
        t[b'\t' as usize] = 0;
        t[b'\n' as usize] = 0;
        t[b'\r' as usize] = 0;
        t[b'{' as usize] = 1;
        t[b'}' as usize] = 1;
        t[b'[' as usize] = 1;
        t[b']' as usize] = 1;
        t[b',' as usize] = 1;
        t[b':' as usize] = 1;
        t[b'-' as usize] = 2;
        let mut i = b'0' as usize;
        while i <= b'9' as usize {
            t[i] = 2;
            i += 1;
        }
        t[b't' as usize] = 3;
        t[b'f' as usize] = 3;
        t[b'n' as usize] = 3;
        t[b'"' as usize] = 4;
        t[b'\\' as usize] = 5;
        t
    };
    let b = input.as_bytes();
    let mut cls = vec![0u8; b.len()];
    for (i, &x) in b.iter().enumerate() {
        cls[i] = C[x as usize];
    }
    let mut out: Vec<(u32, u32)> = Vec::with_capacity(b.len() / 3 + 1);
    let mut in_string = false;
    let mut bs_parity = false;
    let mut str_start = 0usize;
    let mut i = 0;
    while i < b.len() {
        let c = cls[i];
        if in_string {
            if c == 5 {
                bs_parity = !bs_parity;
            } else {
                if c == 4 && !bs_parity {
                    out.push((str_start as u32, i as u32 + 1));
                    in_string = false;
                }
                bs_parity = false;
            }
            i += 1;
            continue;
        }
        match c {
            0 => i += 1,
            1 => {
                out.push((i as u32, i as u32 + 1));
                i += 1;
            }
            4 => {
                str_start = i;
                in_string = true;
                i += 1;
            }
            2 => {
                let n = proto_number_len(b, i);
                match n {
                    Some(n) => {
                        out.push((i as u32, (i + n) as u32));
                        i += n;
                    }
                    None => return Err(parso_core::lex::LexError::at(i)),
                }
            }
            3 => {
                let rest = &b[i..];
                let n = if rest.starts_with(b"true") || rest.starts_with(b"null") {
                    4
                } else if rest.starts_with(b"false") {
                    5
                } else {
                    return Err(parso_core::lex::LexError::at(i));
                };
                out.push((i as u32, (i + n) as u32));
                i += n;
            }
            _ => return Err(parso_core::lex::LexError::at(i)),
        }
    }
    if in_string {
        return Err(parso_core::lex::LexError::at(str_start));
    }
    Ok(out)
}

/// Same maximal-munch number scan the engines use.
fn proto_number_len(b: &[u8], start: usize) -> Option<usize> {
    let digit = |i: usize| b.get(i).is_some_and(|c| c.is_ascii_digit());
    let mut i = start;
    if b.get(i) == Some(&b'-') {
        i += 1;
    }
    match b.get(i) {
        Some(&c) if c == b'0' => i += 1,
        Some(&c) if c.is_ascii_digit() => {
            i += 1;
            while digit(i) {
                i += 1;
            }
        }
        _ => return None,
    }
    let mut len = i - start;
    if b.get(i) == Some(&b'.') && digit(i + 1) {
        i += 2;
        while digit(i) {
            i += 1;
        }
        len = i - start;
    }
    if matches!(b.get(i), Some(&b'e') | Some(&b'E')) {
        let mut j = i + 1;
        if matches!(b.get(j), Some(&b'+') | Some(&b'-')) {
            j += 1;
        }
        if digit(j) {
            j += 1;
            while digit(j) {
                j += 1;
            }
            len = j - start;
        }
    }
    Some(len)
}

fn convert(t: &JsonTok<'_>) -> &'static str {
    // the grammar's payload names (`Str`/`Num`) — the first cut of
    // this bench said "str"/"num", the parse silently returned an
    // empty vec, and the group measured "lex 1 MB, parse nothing"
    // for its whole life; the sanity assert below makes that
    // impossible to reintroduce
    match t {
        JsonTok::Str(_) => "Str",
        JsonTok::Num(_) => "Num",
    }
}

/// gperftools hook, active only under `--profile-time` (see the
/// criterion profiling guide; criterion 0.5 dropped its cpuprofiler
/// feature, so the trait is implemented by hand).
struct Gperf;

impl Profiler for Gperf {
    fn start_profiling(&mut self, benchmark_id: &str, _dir: &std::path::Path) {
        let name = benchmark_id.replace(['/', '\\', ' '], "_");
        cpuprofiler::PROFILER
            .lock()
            .unwrap()
            .start(format!("{name}.pb"))
            .expect("profiler start");
    }

    fn stop_profiling(&mut self, _benchmark_id: &str, _dir: &std::path::Path) {
        cpuprofiler::PROFILER
            .lock()
            .unwrap()
            .stop()
            .expect("profiler stop");
    }
}

/// The parser tiers alone, on prebuilt tokens: the boxed AST and the
/// table tape are the references for the direct-coded tier.
fn bench_lr_tiers(c: &mut Criterion) {
    let by_grammar = parso_json::JsonGrammar::new().unwrap();
    use parso_core::lr::Lr;
    use parso_core::tape::Tree;
    use parso_json::json_grammar as jg;

    let json = Json::new();
    let grammar = parso_json::grammar();
    let lr = Lr::try_compile(&grammar, &jg::START).unwrap();
    let shapes = jg::rule_shapes();
    let periodic = big_doc(10_000);
    let random = random_json(1_000_000, 0x9E37_79B9_7F4A_7C15);
    for (name, doc) in [("periodic", &periodic), ("random", &random)] {
        let spans = parso_json::scan(doc).unwrap();
        let toks = by_grammar.map_tokens(doc, &spans).unwrap();
        let kinds = parso_json::scan_structural(doc).unwrap().kinds;
        let mut g = c.benchmark_group(format!("json/lr/{name}"));
        g.throughput(Throughput::Elements(toks.len() as u64))
            .warm_up_time(Duration::from_millis(300))
            .measurement_time(Duration::from_secs(2))
            .sample_size(20);
        g.bench_function("ast", |b| {
            b.iter(|| lr.parse(&convert, black_box(&toks)).unwrap())
        });
        let mut tape = Vec::with_capacity(toks.len() * 2);
        g.bench_function("table-tape", |b| {
            b.iter(|| {
                tape.clear();
                lr.parse_tape(&convert, black_box(&toks), &mut tape)
                    .unwrap();
                tape.len()
            })
        });
        g.bench_function("direct-tape", |b| {
            b.iter(|| {
                tape.clear();
                jg::parse_kinds(black_box(&kinds), &mut tape).unwrap();
                tape.len()
            })
        });
        let mut tree = Tree::new();
        g.bench_function("direct-tree", |b| {
            b.iter(|| {
                tape.clear();
                jg::parse_kinds(black_box(&kinds), &mut tape).unwrap();
                tree.fold(&shapes, &tape);
                tree.len()
            })
        });
        // Scan to tree with nothing reused: comparable with the typed
        // tiers' time per document, though it builds no typed values.
        g.throughput(Throughput::Bytes(doc.len() as u64));
        g.bench_function("scan-to-tree", |b| {
            b.iter(|| {
                let kinds = parso_json::scan_structural(black_box(doc)).unwrap().kinds;
                let mut tape = Vec::with_capacity(kinds.len() * 2);
                jg::parse_kinds(&kinds, &mut tape).unwrap();
                let mut tree = Tree::new();
                tree.fold(&shapes, &tape);
                tree.len()
            })
        });
        g.finish();
    }
}

/// The typed and untyped tiers on unpredictable documents, for every
/// verdict that the periodic `big_doc` alone can't support.
fn bench_json_random(c: &mut Criterion) {
    let by_grammar = parso_json::JsonGrammar::new().unwrap();
    use parso_json::ReadJson;

    #[derive(ReadJson)]
    #[allow(dead_code)]
    struct Entry {
        id: u64,
        name: String,
        tags: Vec<String>,
        active: bool,
        score: f64,
    }

    const SEED: u64 = 0x9E37_79B9_7F4A_7C15;
    let records = random_records(9_000, SEED); // about 1 MB
    let mut g = c.benchmark_group("json/random-records");
    g.throughput(Throughput::Bytes(records.len() as u64))
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(2))
        .sample_size(20);
    g.bench_function("structural", |b| {
        b.iter(|| parso_json::scan_structural(black_box(&records)).unwrap())
    });
    g.bench_function("parso-native", |b| {
        b.iter(|| {
            parso_json::read::<Vec<Entry>>(black_box(&records))
                .unwrap()
                .len()
        })
    });
    g.bench_function("fused-native", |b| {
        b.iter(|| {
            let mut cur = parso_json::JsonTyped::new(
                parso_json::FusedSource::new(black_box(&records)).unwrap(),
            );
            cur.value::<Vec<Entry>>().unwrap().len()
        })
    });
    #[cfg(feature = "simd")]
    g.bench_function("mask-native", |b| {
        b.iter(|| {
            let mut cur = parso_json::JsonTyped::new(
                parso_json::MaskSource::new(black_box(&records)).unwrap(),
            );
            cur.value::<Vec<Entry>>().unwrap().len()
        })
    });
    g.finish();

    let json = Json::new();
    let doc = random_json(1_000_000, SEED);
    let mut g = c.benchmark_group("json/random");
    g.throughput(Throughput::Bytes(doc.len() as u64))
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(2))
        .sample_size(20);
    g.bench_function("structural", |b| {
        b.iter(|| parso_json::scan_structural(black_box(&doc)).unwrap())
    });
    g.bench_function("parse_ast", |b| {
        b.iter(|| by_grammar.parse_ast(black_box(&doc)).unwrap())
    });
    g.bench_function("parso/value", |b| {
        b.iter(|| json.parse::<Value>(black_box(&doc)).unwrap())
    });
    g.bench_function("serde_json", |b| {
        b.iter(|| serde_json::from_str::<Value>(black_box(&doc)).unwrap())
    });
    g.finish();
}

fn bench_json(c: &mut Criterion) {
    let by_grammar = parso_json::JsonGrammar::new().unwrap();
    let json = Json::new();
    let big = big_doc(10_000); // ~1 MB
    let value: Value = json.parse(&big).unwrap();

    let mut g = c.benchmark_group("json/parse");
    g.throughput(Throughput::Bytes(big.len() as u64))
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(2))
        .sample_size(20);
    g.bench_function("parso/handle", |b| {
        b.iter(|| json.parse::<Value>(black_box(&big)).unwrap())
    });
    // The native DOM: read::<parso Value> — no serde anywhere; the
    // borrowing tier applied to the tree.
    g.bench_function("parso/value", |b| {
        b.iter(|| {
            parso_json::read::<parso_json::Value>(black_box(&big))
                .unwrap()
        })
    });
    g.bench_function("serde_json", |b| {
        b.iter(|| serde_json::from_str::<Value>(black_box(&big)).unwrap())
    });
    g.finish();

    let mut g = c.benchmark_group("json/to_string");
    g.throughput(Throughput::Bytes(serde_json::to_string(&value).unwrap().len() as u64))
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(2))
        .sample_size(20);
    g.bench_function("parso/handle", |b| {
        b.iter(|| json.to_string(black_box(&value)).unwrap())
    });
    g.bench_function("serde_json", |b| {
        b.iter(|| serde_json::to_string(black_box(&value)).unwrap())
    });
    // The write tier (docs/writejson.md): the derived direct-emission
    // writer over the bench document's own shape — no serde
    // dispatch, no Value tree on either side.
    {
        use parso_json::ReadJson;
        #[derive(ReadJson, parso_json::WriteJson)]
        struct WEntry {
            id: u64,
            name: String,
            tags: Vec<String>,
            active: bool,
            score: f64,
        }
        let entries: Vec<WEntry> = parso_json::read(&big).unwrap();
        g.bench_function("parso-native", |b| {
            b.iter(|| parso_json::write(black_box(&entries)).unwrap().len())
        });
    }
    g.finish();

    // Typed target: no Value tree on either side.
    let mut g = c.benchmark_group("json/typed");
    g.throughput(Throughput::Bytes(big.len() as u64))
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(2))
        .sample_size(20);
    g.bench_function("parso-reader", |b| {
        b.iter(|| parso_json::oracle::read_entries(black_box(&big)).unwrap())
    });
    // The native typed tier (docs/readjson.md): the same shape, no
    // serde visitors anywhere in the read path. The cow variant is
    // the borrowing tier — clean strings are slices of the input.
    {
        use parso_json::ReadJson;
        use std::borrow::Cow;
        #[derive(ReadJson)]
        #[allow(non_camel_case_types, dead_code)]
        struct NativeEntry {
            id: u64,
            name: String,
            tags: Vec<String>,
            active: bool,
            score: f64,
        }
        #[derive(ReadJson)]
        #[allow(dead_code)]
        struct NativeCow<'i> {
            id: u64,
            name: Cow<'i, str>,
            tags: Vec<Cow<'i, str>>,
            active: bool,
            score: f64,
        }
        g.bench_function("parso-native", |b| {
            b.iter(|| {
                parso_json::read::<Vec<NativeEntry>>(black_box(&big))
                    .unwrap()
                    .len()
            })
        });
        g.bench_function("parso-native-cow", |b| {
            b.iter(|| {
                parso_json::read::<Vec<NativeCow>>(black_box(&big))
                    .unwrap()
                    .len()
            })
        });
        // The fused tier's receipts: the token stream alone (the
        // compiled pull scanner vs the batch structural pass) and the
        // whole read over the fused source (the walk rides the same
        // pulls — rung (b) made `scan_one` compiled).
        g.bench_function("fused-tokens", |b| {
            b.iter(|| {
                use parso_json::TokSource;
                let mut s =
                    parso_json::FusedSource::new(black_box(&big)).unwrap();
                let mut n = 0usize;
                loop {
                    let t = s.next_tok();
                    if t.is_end() {
                        break;
                    }
                    n += t.len as usize;
                }
                n
            })
        });
        {
            use parso_json::ReadJson;
            #[derive(ReadJson)]
            #[allow(non_camel_case_types, dead_code)]
            struct FusedEntry {
                id: u64,
                name: String,
                tags: Vec<String>,
                active: bool,
                score: f64,
            }
            g.bench_function("fused-native", |b| {
                b.iter(|| {
                    let mut cur = parso_json::JsonTyped::new(
                        parso_json::FusedSource::new(black_box(&big))
                            .unwrap(),
                    );
                    cur.value::<Vec<FusedEntry>>().unwrap().len()
                })
            });
            #[cfg(feature = "simd")]
            {
                #[derive(ReadJson)]
                #[allow(non_camel_case_types, dead_code)]
                struct MaskEntry {
                    id: u64,
                    name: String,
                    tags: Vec<String>,
                    active: bool,
                    score: f64,
                }
                g.bench_function("mask-native", |b| {
                    b.iter(|| {
                        let mut cur = parso_json::JsonTyped::new(
                            parso_json::MaskSource::new(black_box(&big))
                                .unwrap(),
                        );
                        cur.value::<Vec<MaskEntry>>().unwrap().len()
                    })
                });
            }
        }
    }
    g.bench_function("parso-parse", |b| {
        b.iter(|| json.parse::<Vec<Entry>>(black_box(&big)).unwrap())
    });
    g.bench_function("serde_json-parse", |b| {
        b.iter(|| serde_json::from_str::<Vec<Entry>>(black_box(&big)).unwrap())
    });
    let entries: Vec<Entry> = json.parse(&big).unwrap();
    g.bench_function("parso-to_string", |b| {
        b.iter(|| json.to_string(black_box(&entries)).unwrap())
    });
    g.bench_function("serde_json-to_string", |b| {
        b.iter(|| serde_json::to_string(black_box(&entries)).unwrap())
    });
    g.finish();

    // Small documents: per-call overhead. The free function pays full
    // construction every call; the handle pays only the actual parse.
    let mut g = c.benchmark_group("json/small");
    g.warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(2))
        .sample_size(20);
    g.bench_function("parso/handle", |b| {
        b.iter(|| json.parse::<Value>(black_box(SMALL)).unwrap())
    });
    g.bench_function("serde_json", |b| {
        b.iter(|| serde_json::from_str::<Value>(black_box(SMALL)).unwrap())
    });
    g.finish();

    // Stage breakdown, prebuilt handles.
    let byte_lexer = parso_json::lexer().compile_bytes().unwrap();
    let json_grammar = parso_json::grammar();
    let parser = json_grammar.compile(&parso_json::json_grammar::START).unwrap();
    let mut g = c.benchmark_group("json/stages");
    g.throughput(Throughput::Bytes(big.len() as u64))
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(2))
        .sample_size(20);
    g.bench_function("construct", |b| {
        b.iter(|| parso_json::JsonGrammar::new().unwrap())
    });
    g.bench_function("lex-only", |b| {
        b.iter(|| byte_lexer.lex_str(black_box(&big)).unwrap())
    });
    // The emitted scanner (lexer! codegen) on the same document — the
    // top bucket in the gperftools profile of typed parse.
    g.bench_function("scan", |b| {
        b.iter(|| parso_json::scan(black_box(&big)).unwrap())
    });
    // The macro-emitted structural pass (the streaming path's
    // scanner). Sanity: one position per token, escapes included.
    let probe = r#"[{"a":"x\"y","b":-1.5e3,"c":true,"d":null,"e":false}]"#;
    assert_eq!(
        parso_json::scan_structural(probe).unwrap().spans.len(),
        parso_json::scan(probe).unwrap().len(),
        "the structural pass must produce one position per token"
    );
    assert_eq!(
        parso_json::scan_structural(&big).unwrap().spans.len(),
        parso_json::scan(&big).unwrap().len(),
        "the structural pass must produce one position per token"
    );
    #[cfg(feature = "simd")]
    g.bench_function("mask-tokens", |b| {
        b.iter(|| {
            parso_json::MaskSource::new(black_box(&big))
                .unwrap()
                .count()
        })
    });
    g.bench_function("structural", |b| {
        b.iter(|| parso_json::scan_structural(black_box(&big)).unwrap())
    });
    // Mask-compact prototype: branch-free classify, then parity walk.
    assert_eq!(
        structural_masks(&big).unwrap().len(),
        parso_json::scan(&big).unwrap().len(),
        "the mask prototype must produce one position per token"
    );
    g.bench_function("structural-masks", |b| {
        b.iter(|| structural_masks(black_box(&big)))
    });
    g.bench_function("lex+map+lr-parse", |b| {
        // the map rides the PROVED bridge (Json::map_tokens) — the
        // hand kind→Tok map this replaced carried the same catch-all
        // disease as the library's, and the local convert's wrong
        // payload names made every parse empty
        let tokens = by_grammar.map_tokens(&big, &byte_lexer.lex_str(&big).unwrap()).unwrap();
        let sane = parser.parse(convert, &tokens);
        assert!(
            !sane.is_empty(),
            "the lex+map+lr-parse group must actually parse"
        );
        b.iter(|| {
            let spans = byte_lexer.lex_str(black_box(&big)).unwrap();
            let tokens = by_grammar.map_tokens(&big, &spans).unwrap();
            parser.parse(convert, &tokens).len()
        })
    });
    g.bench_function("parse_ast", |b| {
        b.iter(|| by_grammar.parse_ast(black_box(&big)).unwrap())
    });
    g.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().with_profiler(Gperf);
    targets = bench_json, bench_json_random, bench_lr_tiers
}
criterion_main!(benches);
