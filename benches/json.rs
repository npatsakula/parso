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
use criterion::Criterion;
use criterion::Throughput;
use parso::cfg::Tok;
use parso::json::Json;
use parso::json::JsonTok;
use serde_json::Value;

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

    // Small documents: per-call overhead. The free function pays full
    // construction every call; the handle pays only the actual parse.
    let mut g = c.benchmark_group("json/small");
    g.warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(2))
        .sample_size(20);
    g.bench_function("parso/handle", |b| {
        b.iter(|| json.parse::<Value>(black_box(SMALL)).unwrap())
    });
    g.bench_function("parso/free-fn", |b| {
        b.iter(|| parso::json::from_str::<Value>(black_box(SMALL)).unwrap())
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

criterion_group!(benches, bench_json);
criterion_main!(benches);
