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
use criterion::profiler::Profiler;
use criterion::Criterion;
use criterion::Throughput;

/// gperftools hook, active only under `--profile-time` (see
/// benches/json.rs).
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

lexer! {
    Nums {
        ws    = [' ' '\n'];
        Num   = '-'? ('0' | ['1'..='9'] ['0'..='9']*) ('.' ['0'..='9']+)? (('e' | 'E') ('+' | '-')? ['0'..='9']+)?;
        Ident = ['a'..='z']+;
    }
}

fn num_tables() -> parso::lex::ByteLexer {
    use parso::re::Re;
    let d = Re::set('0'..='9');
    let int = Re::sym('0').union(Re::set('1'..='9').concat(d.clone().star()));
    let frac = Re::sym('.').concat(d.clone().plus()).opt();
    let exp = Re::set(['e', 'E'])
        .concat(Re::set(['+', '-']).opt())
        .concat(d.plus())
        .opt();
    let num = Re::sym('-').opt().concat(int).concat(frac).concat(exp);
    let lexer = Lexer::new(
        ' ',
        Re::set([' ', '\n']),
        vec![num, Re::set('a'..='z').plus()],
    )
    .unwrap();
    lexer.compile_bytes().unwrap()
}

fn num_doc(entries: usize) -> String {
    let mut out = String::new();
    for i in 0..entries {
        if i > 0 {
            out.push(' ');
        }
        // A mix of integer, fractional and exponent forms.
        out.push_str(&format!("{} {}.{}e{} -{}", i, i % 97, i % 89, i % 13, i % 7));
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
    group.bench_function("strs/structural", |b| {
        b.iter(|| strs::structural(black_box(&str_text)).unwrap())
    });

    // The Staged template: number-heavy documents.
    let num_text = num_doc(6_000); // ~50 KB, mostly numeric
    let num_tables = num_tables();
    group.throughput(Throughput::Bytes(num_text.len() as u64));
    group.bench_function("nums/emitted", |b| {
        b.iter(|| nums::lex(black_box(&num_text)).unwrap())
    });
    group.bench_function("nums/structural", |b| {
        b.iter(|| nums::structural(black_box(&num_text)).unwrap())
    });
    group.bench_function("nums/tables", |b| {
        b.iter(|| num_tables.lex_str(black_box(&num_text)).unwrap())
    });
    group.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().with_profiler(Gperf);
    targets = bench_dsl
}
criterion_main!(benches);
