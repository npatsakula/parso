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
use parso_core::re::Re;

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

fn table_engine() -> parso::ir::LexIr {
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
    parso::ir::LexIr::of_text(&lexer).unwrap()
}

lexer! {
    Strs {
        ws    = [' ' '\n'];
        Ident = ['a'..='z'] ['a'..='z' '0'..='9']*;
        Comma = ',';
        Str   = '"' ( [^'"' '\\'] | '\\' ['"' '\\' '/' 'b' 'f' 'n' 'r' 't'] | '\\' 'u' ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] )* '"';
    }
}

fn str_tables() -> parso::ir::LexIr {
    use parso_core::re::Re;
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
    parso::ir::LexIr::of_text(&lexer).unwrap()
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

fn num_tables() -> parso::ir::LexIr {
    use parso_core::re::Re;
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
    parso::ir::LexIr::of_text(&lexer).unwrap()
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

/// A small seeded generator, so random corpora are the same every run.
/// The periodic documents let the branch predictor learn the input, so
/// every verdict needs these too (docs/codegen-revision.md).
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
    fn digits(&mut self, out: &mut String, len: u64) {
        for _ in 0..len {
            out.push(char::from(b'0' + self.below(10) as u8));
        }
    }
    fn letters(&mut self, out: &mut String, len: u64) {
        for _ in 0..len {
            out.push(char::from(b'a' + self.below(26) as u8));
        }
    }
    fn ws(&mut self, out: &mut String) {
        out.push(if self.below(4) == 0 { '\n' } else { ' ' });
        if self.below(4) == 0 {
            out.push(' ');
        }
    }
}

fn random_doc(bytes: usize, seed: u64) -> String {
    let mut r = Rng(seed);
    let mut out = String::with_capacity(bytes + 32);
    while out.len() < bytes {
        match r.below(10) {
            0..=3 => {
                // `z` first keeps it from spelling a keyword.
                out.push('z');
                let len = r.below(9);
                r.letters(&mut out, len);
            }
            4 | 5 => {
                let len = 1 + r.below(8);
                r.digits(&mut out, len);
            }
            6 => out.push_str(["let", "if", "else", "while"][r.below(4) as usize]),
            7 => out.push_str(if r.below(2) == 0 { "==" } else { "=" }),
            8 => out.push('+'),
            _ => out.push(';'),
        }
        r.ws(&mut out);
    }
    out
}

fn random_str_doc(bytes: usize, seed: u64) -> String {
    let mut r = Rng(seed);
    let mut out = String::with_capacity(bytes + 128);
    while out.len() < bytes {
        match r.below(8) {
            0 => {
                let len = 1 + r.below(8);
                r.letters(&mut out, len);
            }
            1 => out.push(','),
            _ => {
                out.push('"');
                for _ in 0..r.below(60) {
                    match r.below(24) {
                        0 => out.push_str("\\\""),
                        1 => out.push_str("\\n"),
                        2 => out.push_str("\\u00e9"),
                        3 => out.push('é'),
                        4 => out.push('中'),
                        _ => r.letters(&mut out, 1),
                    }
                }
                out.push('"');
            }
        }
        r.ws(&mut out);
    }
    out
}

fn random_num_doc(bytes: usize, seed: u64) -> String {
    let mut r = Rng(seed);
    let mut out = String::with_capacity(bytes + 64);
    while out.len() < bytes {
        if r.below(8) == 0 {
            let len = 1 + r.below(6);
            r.letters(&mut out, len);
        } else {
            if r.below(3) == 0 {
                out.push('-');
            }
            if r.below(8) == 0 {
                out.push('0');
            } else {
                out.push(char::from(b'1' + r.below(9) as u8));
                let len = r.below(9);
                r.digits(&mut out, len);
            }
            if r.below(2) == 0 {
                out.push('.');
                let len = 1 + r.below(6);
                r.digits(&mut out, len);
            }
            if r.below(3) == 0 {
                out.push(if r.below(2) == 0 { 'e' } else { 'E' });
                match r.below(3) {
                    0 => out.push('+'),
                    1 => out.push('-'),
                    _ => {}
                }
                let len = 1 + r.below(3);
                r.digits(&mut out, len);
            }
        }
        r.ws(&mut out);
    }
    out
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
        b.iter(|| tables.spans(black_box(&text)).unwrap())
    });

    // The Delimited template: string-heavy documents.
    let str_text = str_doc(8_000); // ~50 KB, most bytes inside strings
    let str_tables = str_tables();
    group.throughput(Throughput::Bytes(str_text.len() as u64));
    group.bench_function("strs/emitted", |b| {
        b.iter(|| strs::lex(black_box(&str_text)).unwrap())
    });
    group.bench_function("strs/tables", |b| {
        b.iter(|| str_tables.spans(black_box(&str_text)).unwrap())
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
        b.iter(|| num_tables.spans(black_box(&num_text)).unwrap())
    });

    // The same tiers on unpredictable documents of about the same size.
    const SEED: u64 = 0x9E37_79B9_7F4A_7C15;
    let random = random_doc(60_000, SEED);
    group.throughput(Throughput::Bytes(random.len() as u64));
    group.bench_function("random/emitted", |b| {
        b.iter(|| bench::lex(black_box(&random)).unwrap())
    });
    group.bench_function("random/tables", |b| {
        b.iter(|| tables.spans(black_box(&random)).unwrap())
    });
    let random_strs = random_str_doc(50_000, SEED);
    group.throughput(Throughput::Bytes(random_strs.len() as u64));
    group.bench_function("random-strs/emitted", |b| {
        b.iter(|| strs::lex(black_box(&random_strs)).unwrap())
    });
    group.bench_function("random-strs/tables", |b| {
        b.iter(|| str_tables.spans(black_box(&random_strs)).unwrap())
    });
    group.bench_function("random-strs/structural", |b| {
        b.iter(|| strs::structural(black_box(&random_strs)).unwrap())
    });
    let random_nums = random_num_doc(50_000, SEED);
    group.throughput(Throughput::Bytes(random_nums.len() as u64));
    group.bench_function("random-nums/emitted", |b| {
        b.iter(|| nums::lex(black_box(&random_nums)).unwrap())
    });
    group.bench_function("random-nums/structural", |b| {
        b.iter(|| nums::structural(black_box(&random_nums)).unwrap())
    });
    group.bench_function("random-nums/tables", |b| {
        b.iter(|| num_tables.spans(black_box(&random_nums)).unwrap())
    });
    group.finish();
}

criterion_group! {
    name = benches;
    config = Criterion::default().with_profiler(Gperf);
    targets = bench_dsl
}
criterion_main!(benches);
