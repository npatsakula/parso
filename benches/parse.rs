//! Parser throughput: span-forest (reference) vs compiled LR(1) on the
//! doc expression grammar from `Lex.hs`.
//!
//! Run with `cargo bench`.

use std::time::Duration;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use criterion::black_box;
use criterion::criterion_group;
use criterion::criterion_main;
use criterion::Criterion;
use criterion::Throughput;
use parso::cfg::{Grammar, Sym, Tok};

type G = Grammar<&'static str, &'static str, &'static str, &'static str, &'static str>;
type T = Tok<&'static str, char>;

fn doc_grammar() -> G {
    use Sym::{Exact as e, NonTerm as n, Payload as p};
    G::from_prods([
        ("expr", "term", Some("id"), vec![p("id")]),
        ("expr", "term", None, vec![e("("), n("expr"), e(")")]),
        ("expr", "product", None, vec![n("term")]),
        ("expr", "product", Some("times"), vec![n("product"), e("*"), n("term")]),
        ("expr", "expr", None, vec![n("product")]),
        ("expr", "expr", Some("plus"), vec![n("expr"), e("+"), n("product")]),
    ])
    .unwrap()
}

/// `a + a * a + a * a …` — a long valid expression.
fn tokens(count: usize) -> Vec<T> {
    let mut out = Vec::with_capacity(count * 2);
    out.push(T::Payload('a'));
    for i in 1..count {
        out.push(T::Exact(if i % 2 == 0 { "*" } else { "+" }));
        out.push(T::Payload('a'));
    }
    out
}

fn bench_parse(c: &mut Criterion) {
    let grammar = doc_grammar();
    let compiled = grammar.compile(&"expr").unwrap();
    assert!(compiled.uses_lr());
    let conv = |_: &char| "id";
    // The span-forest reference is O(n³)-with-cloning — a 2k-token
    // parse already takes minutes. Keep the shared comparison at an
    // input the reference can chew (~200 tokens); the LR engine also
    // gets a 40k-token run below to show linear scaling.
    let input = tokens(100); // ~200 tokens

    let mut group = c.benchmark_group("parser");
    group
        .throughput(Throughput::Elements(input.len() as u64))
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(2))
        .sample_size(20);

    group.bench_function("forest", |b| {
        b.iter(|| grammar.parse(&"expr", conv, black_box(&input)))
    });
    group.bench_function("lr", |b| {
        b.iter(|| compiled.parse(conv, black_box(&input)))
    });

    // LR alone on a much larger input, to show linear scaling.
    let big = tokens(20_000);
    group.throughput(Throughput::Elements(big.len() as u64));
    group.bench_function("lr/40k-tokens", |b| {
        b.iter(|| compiled.parse(conv, black_box(&big)))
    });
    group.finish();
}

criterion_group!(benches, bench_parse);
criterion_main!(benches);
