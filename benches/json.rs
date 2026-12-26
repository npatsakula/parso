//! JSON benchmarks: parso's reusable `Json` handle vs serde_json, plus a
//! per-stage breakdown (construction, lexing, parse, serialization) to
//! show where tuning should go. `json/small` includes the free-function
//! form to quantify what per-call construction costs.
//!
//! Run with `cargo bench --features serde --bench json`.

use std::time::Duration;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use criterion::black_box;
use criterion::criterion_group;
use criterion::criterion_main;
use criterion::profiler::Profiler;
use criterion::Criterion;
use criterion::Throughput;
use parso::cfg::Tok;
use parso::json::Json;
use parso::json::JsonTok;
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

const SMALL: &str = r#"{"a": 1, "b": [true, null], "c": "x"}"#;

fn convert(t: &JsonTok<'_>) -> &'static str {
    match t {
        JsonTok::Str(_) => "str",
        JsonTok::Num(_) => "num",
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

fn bench_json(c: &mut Criterion) {
    let json = Json::new().unwrap();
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
    g.finish();

    // Typed target: no Value tree on either side.
    let mut g = c.benchmark_group("json/typed");
    g.throughput(Throughput::Bytes(big.len() as u64))
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(2))
        .sample_size(20);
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
    let byte_lexer = json.lexer().compile_bytes().unwrap();
    let json_grammar = parso::json::grammar();
    let parser = json_grammar.compile(&"value").unwrap();
    let mut g = c.benchmark_group("json/stages");
    g.throughput(Throughput::Bytes(big.len() as u64))
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(2))
        .sample_size(20);
    g.bench_function("construct", |b| {
        b.iter(|| Json::new().unwrap())
    });
    g.bench_function("lex-only", |b| {
        b.iter(|| byte_lexer.lex_str(black_box(&big)).unwrap())
    });
    // The emitted scanner (lexer! codegen) on the same document — the
    // top bucket in the gperftools profile of typed parse.
    g.bench_function("scan", |b| {
        b.iter(|| parso::json::scan(black_box(&big)).unwrap())
    });
    // The macro-emitted structural pass (the streaming path's
    // scanner). Sanity: one position per token, escapes included.
    let probe = r#"[{"a":"x\"y","b":-1.5e3,"c":true,"d":null,"e":false}]"#;
    assert_eq!(
        parso::json::scan_structural(probe).unwrap().len(),
        parso::json::scan(probe).unwrap().len(),
        "the structural pass must produce one position per token"
    );
    assert_eq!(
        parso::json::scan_structural(&big).unwrap().len(),
        parso::json::scan(&big).unwrap().len(),
        "the structural pass must produce one position per token"
    );
    g.bench_function("structural", |b| {
        b.iter(|| parso::json::scan_structural(black_box(&big)).unwrap())
    });
    g.bench_function("lex+map+lr-parse", |b| {
        b.iter(|| {
            let spans = byte_lexer.lex_str(black_box(&big)).unwrap();
            let tokens: Vec<Tok<char, JsonTok<'_>>> = spans
                .iter()
                .map(|s| match s.kind {
                    0 => Tok::Payload(JsonTok::Str(&big[s.start..s.start + s.len])),
                    1 => Tok::Payload(JsonTok::Num(&big[s.start..s.start + s.len])),
                    2 => Tok::Exact('{'),
                    3 => Tok::Exact('}'),
                    4 => Tok::Exact('['),
                    5 => Tok::Exact(']'),
                    6 => Tok::Exact(','),
                    7 => Tok::Exact(':'),
                    8 => Tok::Exact('t'),
                    9 => Tok::Exact('f'),
                    _ => Tok::Exact('n'),
                })
                .collect();
            parser.parse(convert, &tokens).len()
        })
    });
    g.bench_function("parse_ast", |b| {
        b.iter(|| json.parse_ast(black_box(&big)).unwrap())
    });
    g.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().with_profiler(Gperf);
    targets = bench_json
}
criterion_main!(benches);
