//! Lexer throughput baseline: compiled-DFA engine vs the derivative
//! reference engine, on a representative programming-language token set.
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
use parso::lex::Lexer;
use parso_core::re::Re;

fn sym(c: char) -> Re<char> {
    Re::sym(c)
}

fn string(s: &str) -> Re<char> {
    Re::string(s.chars())
}

/// Keywords, identifiers (minus keywords), numbers, operators — the
/// realistic token mix of a small language.
fn regexes() -> Vec<Re<char>> {
    let letters = Re::union_all(('a'..='z').map(Re::sym));
    let mut ident = letters.clone().plus();
    for kw in ["let", "if", "else", "while"] {
        ident = ident.inter(string(kw).complement());
    }
    vec![
        string("let"),
        string("if"),
        string("else"),
        string("while"),
        ident,
        Re::union_all(('0'..='9').map(Re::sym)).plus(),
        string("=="),
        string("="),
        string("+"),
        string("-"),
        string("*"),
        string("/"),
        sym('('),
        sym(')'),
        sym(';'),
    ]
}

fn ws() -> Re<char> {
    sym(' ').union(sym('\n'))
}

fn input(kb: usize) -> String {
    let line = "let x1 = 1010 ; if x1 == 0110 then foo - bar / 2 * 3 else done ; while alpha ; \n";
    line.repeat(kb)
}

fn bench_lex(c: &mut Criterion) {
    let text = input(600); // ~60 KB
    let dfa = Lexer::new(' ', ws(), regexes()).unwrap();
    let reference = Lexer::new_reference(' ', ws(), regexes()).unwrap();

    let mut group = c.benchmark_group("lexer");
    group
        .throughput(Throughput::Bytes(text.len() as u64))
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(2))
        .sample_size(30);

    let byte_lexer = parso::ir::LexIr::of_text(&dfa).expect("all leaves ASCII");
    group.bench_function("bytes/spans", |b| {
        b.iter(|| byte_lexer.spans(black_box(&text)).unwrap())
    });
    group.bench_function("dfa/spans", |b| {
        b.iter(|| dfa.lex_spans(black_box(text.chars())).unwrap())
    });
    group.bench_function("dfa/tokens", |b| {
        b.iter(|| dfa.lex(black_box(text.chars())).unwrap())
    });
    group.bench_function("reference/spans", |b| {
        b.iter(|| reference.lex_spans(black_box(text.chars())).unwrap())
    });
    group.bench_function("reference/tokens", |b| {
        b.iter(|| reference.lex(black_box(text.chars())).unwrap())
    });
    group.finish();
}

criterion_group!(benches, bench_lex);
criterion_main!(benches);
