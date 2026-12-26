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
use parso_core::cfg::{Grammar, Sym, Tok};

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

/// A small seeded generator, so random corpora are the same every run.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// A valid expression with unpredictable shape: parens at random depths
/// and operators in random order, so subtrees grow and branches can't be
/// learned the way `tokens`' fixed rhythm can.
fn random_tokens(count: usize, seed: u64) -> Vec<T> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(count + 64);
    let mut depth = 0usize;
    while out.len() < count {
        while depth < 64 && rng.below(10) < 3 {
            out.push(T::Exact("("));
            depth += 1;
        }
        out.push(T::Payload('a'));
        while depth > 0 && rng.below(10) < 3 {
            out.push(T::Exact(")"));
            depth -= 1;
        }
        out.push(T::Exact(if rng.below(2) == 0 { "*" } else { "+" }));
    }
    out.push(T::Payload('a'));
    for _ in 0..depth {
        out.push(T::Exact(")"));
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
    let random = random_tokens(40_000, 0x9E37_79B9_7F4A_7C15);
    group.throughput(Throughput::Elements(random.len() as u64));
    group.bench_function("lr/40k-random", |b| {
        b.iter(|| compiled.parse(conv, black_box(&random)))
    });
    group.finish();
}

criterion_group!(benches, bench_parse);
criterion_main!(benches);
