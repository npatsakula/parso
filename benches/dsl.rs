//! DSL lexer throughput: the emitted specialized codegen against the
//! table engine over the same grammar and document.
//!
//! Run with `cargo bench --features macros --bench dsl`.

use std::time::Duration;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use criterion::black_box;
use criterion::criterion_group;
use criterion::criterion_main;
use criterion::Criterion;
use criterion::Throughput;
use parso::lex::Lexer;
use parso::lexer;
use parso::re::Re;

lexer! {
    Bench {
        ws     = [' ' '\n'];
        Ident  = ['a'..='z'] ['a'..='z' '0'..='9']* - "let" - "if" - "else" - "while";
        Int    = ['0'..='9']+;
        Let    = "let";
        If     = "if";
        Else   = "else";
        While  = "while";
        Eq     = "==";
        Assign = "=";
        Plus   = "+";
        Semi   = ";";
    }
}

fn table_engine() -> parso::lex::ByteLexer {
    let letters = Re::set('a'..='z');
    let ident_rest = Re::set(('a'..='z').chain('0'..='9'));
    let mut ident = letters.clone().concat(ident_rest.star());
    for kw in ["let", "if", "else", "while"] {
        ident = ident.inter(Re::string(kw.chars()).complement());
    }
    let s = |k: &str| Re::string(k.chars());
    let regexes = vec![
        ident,
        Re::set('0'..='9').plus(),
        s("let"),
        s("if"),
        s("else"),
        s("while"),
        s("=="),
        s("="),
        s("+"),
        s(";"),
    ];
    let lexer = Lexer::new(' ', Re::set([' ', '\n']), regexes).unwrap();
    lexer.compile_bytes().unwrap()
}

lexer! {
    Strs {
        ws    = [' ' '\n'];
        Ident = ['a'..='z'] ['a'..='z' '0'..='9']*;
        Comma = ',';
        Str   = '"' ( [^'"' '\\'] | '\\' ['"' '\\' '/' 'b' 'f' 'n' 'r' 't'] | '\\' 'u' ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] )* '"';
    }
}

fn str_tables() -> parso::lex::ByteLexer {
    use parso::re::Re;
    let hex = Re::set(('0'..='9').chain('a'..='f').chain('A'..='F'));
    let body = Re::not_set(['"', '\\']);
    let simple =
        Re::sym('\\').concat(Re::set(['"', '\\', '/', 'b', 'f', 'n', 'r', 't']));
    let uni = Re::sym('\\')
        .concat(Re::sym('u'))
        .concat(hex.clone())
        .concat(hex.clone())
        .concat(hex.clone())
        .concat(hex);
    let string = Re::sym('"')
        .concat(body.union(simple).union(uni).star())
        .concat(Re::sym('"'));
    let ident = Re::set('a'..='z').concat(Re::set(('a'..='z').chain('0'..='9')).star());
    let lexer = Lexer::new(
        ' ',
        Re::set([' ', '\n']),
        vec![ident, Re::sym(','), string],
    )
    .unwrap();
    lexer.compile_bytes().unwrap()
}

fn str_doc(entries: usize) -> String {
    let mut out = String::new();
    for i in 0..entries {
        if i > 0 {
            out.push_str(", ");
        }
        let user = format!("user{i}");
        out.push_str(&format!(
            "\"{user} with a \\\"quoted\\\" Aword and é中😀 inside\""
        ));
    }
    out
}

fn doc(kb: usize) -> String {
    let line = "let x1 = 1010 ; if x1 == 0110 then foo bar 2 3 else done ; while alpha ; \n";
    line.repeat(kb)
}

fn bench_dsl(c: &mut Criterion) {
    let text = doc(600); // ~60 KB
    let tables = table_engine();

    let mut group = c.benchmark_group("dsl");
    group
        .throughput(Throughput::Bytes(text.len() as u64))
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_secs(2))
        .sample_size(30);

    group.bench_function("emitted", |b| {
        b.iter(|| bench::lex(black_box(&text)).unwrap())
    });
    group.bench_function("tables", |b| {
        b.iter(|| tables.lex_str(black_box(&text)).unwrap())
    });

    // The Delimited template: string-heavy documents.
    let str_text = str_doc(8_000); // ~50 KB, most bytes inside strings
    let str_tables = str_tables();
    group.throughput(Throughput::Bytes(str_text.len() as u64));
    group.bench_function("strs/emitted", |b| {
        b.iter(|| strs::lex(black_box(&str_text)).unwrap())
    });
    group.bench_function("strs/tables", |b| {
        b.iter(|| str_tables.lex_str(black_box(&str_text)).unwrap())
    });
    group.finish();
}

criterion_group!(benches, bench_dsl);
criterion_main!(benches);
