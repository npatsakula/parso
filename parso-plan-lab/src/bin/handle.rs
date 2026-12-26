//! What a parser built while a program runs costs to build, stage by
//! stage, and how fast it lexes beside the scanner the macros emit of
//! the same description.
//!
//! `handle [PASSES]`: for JSON, TOML and Nix, the least of PASSES
//! (default 5) of each stage: the description read from its text, the
//! lexer lowered and held to its checks, its automata over bytes, the
//! grammar lowered and built, its certificate, its tables; then the
//! whole of `Handle`'s construction, which is all of them. Then MB/s of
//! the handle's `lex` and of the emitted scanner, and of its `parse`
//! and of the emitted parser, on the corpora that are there: JSON's
//! grammar emits no tree, so its emitted column is the scanner and the
//! reductions; Nix's is the tree in its types. Under `LAB_INS=1` the
//! building stages are millions of instructions retired, not ms.

use std::hint::black_box;
use std::path::Path;
use std::time::Instant;

use parso_core::lr::Lr;
use parso_dsl::grammar::{Grammar, NEXT_TIER};
use parso_dsl::handle::Handle;
use parso_dsl::parser::{Tokens, split};
use parso_dsl::{lexer, text};

/// The least of `passes` runs, in ms; under `LAB_INS`, in millions of
/// instructions retired, which other work on the machine does not move.
fn least(passes: usize, mut run: impl FnMut()) -> f64 {
    let ins = std::env::var_os("LAB_INS").is_some();
    (0..passes)
        .map(|_| {
            let (start, retired) = (Instant::now(), parso_plan_lab::counters::retired()[0]);
            run();
            match ins {
                true => (parso_plan_lab::counters::retired()[0] - retired) as f64 / 1e6,
                false => start.elapsed().as_secs_f64() * 1e3,
            }
        })
        .fold(f64::INFINITY, f64::min)
}

fn stages(name: &str, passes: usize, read: &dyn Fn() -> (lexer::Lexer, Grammar), whole: &dyn Fn() -> Handle) {
    let (lexer, grammar) = read();
    let lowered = lexer.lower().unwrap();
    let moded = lowered.is_moded();
    let grammar_lowered = grammar.lower().unwrap();
    let built = grammar_lowered.built().unwrap();
    let start = grammar_lowered.start.as_str();
    let row = [
        least(passes, || drop(black_box(read()))),
        least(passes, || match moded {
            true => drop(black_box(lexer.lower().unwrap().moded().unwrap().seps)),
            false => drop(black_box(lexer.lower().unwrap().plain().unwrap().ws_chars)),
        }),
        match moded {
            true => {
                let checked = lowered.moded().unwrap().checked;
                least(passes, || {
                    black_box(checked.compile_bytes().is_some());
                })
            }
            false => {
                let checked = lowered.plain().unwrap().checked;
                least(passes, || {
                    black_box(checked.compile_bytes().is_some());
                })
            }
        },
        least(passes, || {
            black_box(grammar.lower().unwrap().built().is_ok());
        }),
        least(passes, || drop(black_box(built.certify(&start)))),
        least(passes, || {
            let lr = Lr::try_compile(&built, &start).unwrap().without_units(|prod| prod.is_some_and(|p| *p == NEXT_TIER));
            black_box(lr.plan().states());
        }),
        least(passes, || {
            black_box(whole().kinds().len());
        }),
    ];
    println!(
        "{name:6} {:8.2} {:8.2} {:8.2} {:8.2} {:8.2} {:8.2} {:9.2}",
        row[0], row[1], row[2], row[3], row[4], row[5], row[6]
    );
}

fn files(dir: &str, ext: &str) -> Vec<(String, Vec<u8>)> {
    fn walk(dir: &Path, ext: &str, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            match path.is_dir() {
                true => walk(&path, ext, out),
                false if path.to_string_lossy().ends_with(ext) => out.push(path),
                false => {}
            }
        }
    }
    let mut found = Vec::new();
    walk(&Path::new(env!("CARGO_MANIFEST_DIR")).join("corpora").join(dir), ext, &mut found);
    found.sort();
    found.into_iter().filter_map(|path| Some((path.file_name()?.to_string_lossy().into_owned(), std::fs::read(&path).ok()?))).collect()
}

/// MB/s of `run` over `docs`, by the least time of `passes`.
fn rate(passes: usize, docs: &[String], run: &dyn Fn(&str) -> usize) -> f64 {
    let bytes: usize = docs.iter().map(String::len).sum();
    let ms = least(passes, || {
        for doc in docs {
            black_box(run(doc));
        }
    });
    bytes as f64 / 1e6 / (ms / 1e3)
}

fn main() {
    let passes = std::env::args().nth(1).and_then(|passes| passes.parse().ok()).unwrap_or(5);
    let unit = if std::env::var_os("LAB_INS").is_some() { "M ins" } else { "ms" };
    println!("building, {unit:<5} read  checks automata  grammar  certify   tables    handle");
    {
        use parso_json::grammar::{json_grammar, jsontoken};
        let read = || (text::lexer(jsontoken::DSL).unwrap(), text::grammar(json_grammar::DSL).unwrap());
        stages("json", passes, &read, &|| {
            let (lexer, grammar) = read();
            Handle::from_parts(&Tokens::Text(lexer), &grammar).unwrap()
        });
    }
    {
        use parso_toml::grammar::{toml_grammar, tomllex};
        let read = || (text::lexer(tomllex::DSL).unwrap(), text::grammar(toml_grammar::DSL).unwrap());
        stages("toml", passes, &read, &|| {
            let (lexer, grammar) = read();
            Handle::from_parts(&Tokens::Text(lexer), &grammar).unwrap()
        });
    }
    {
        use parso_nix::grammar::nix;
        let read = || {
            let halves = split(&text::parser(nix::DSL).unwrap()).unwrap();
            let Tokens::Text(lexer) = halves.tokens else { unreachable!("Nix is text") };
            (lexer, halves.grammar)
        };
        stages("nix", passes, &read, &|| Handle::build(&text::parser(nix::DSL).unwrap()).unwrap());
    }

    // A handle extended: rules over the tokens there are, the lexer kept,
    // and a rule that says new text, the lexer built again.
    {
        use parso_nix::grammar::nix;
        let handle = Handle::build(&text::parser(nix::DSL).unwrap()).unwrap();
        let rules = r#"more { rule expr { "(" "..." ")" = "dots" } }"#;
        let token = r#"more { rule expr { "[" "|" expr "|" "]" = "bars" } }"#;
        assert!(handle.extend(rules).unwrap().parse("f (...) x").is_ok() && handle.parse("f (...) x").is_err());
        assert!(handle.extend(token).unwrap().parse("[| a b |] ++ [ c ]").is_ok());
        println!("\nextending nix, {unit}: a rule {:.2}, a rule and a token {:.2}", least(passes, || drop(black_box(handle.extend(rules)))), least(passes, || drop(black_box(handle.extend(token)))));
    }

    println!("\nMB/s                    lex  emitted    parse  emitted");
    let text_of = |docs: Vec<(String, Vec<u8>)>| docs.into_iter().filter_map(|(name, doc)| Some((name, String::from_utf8(doc).ok()?))).collect::<Vec<_>>();
    {
        use parso_json::grammar::{json_grammar, jsontoken};
        let handle = Handle::from_parts(&Tokens::Text(text::lexer(jsontoken::DSL).unwrap()), &text::grammar(json_grammar::DSL).unwrap()).unwrap();
        for (name, doc) in text_of(files("json", ".json")) {
            let docs = [doc];
            let ours = rate(passes, &docs, &|doc| handle.lex(doc).map_or(0, |scan| scan.kinds.len()));
            let theirs = rate(passes, &docs, &|doc| jsontoken::structural(doc).map_or(0, |scan| scan.kinds.len()));
            let tree = rate(passes, &docs, &|doc| handle.parse(doc).map_or(0, |tree| tree.tape().len()));
            let tape = rate(passes, &docs, &|doc| {
                let scan = jsontoken::structural(doc).unwrap();
                let mut tape = Vec::new();
                json_grammar::parse_kinds(&scan.kinds, &mut tape).map_or(0, |()| tape.len())
            });
            println!("{name:20} {ours:7.0} {theirs:8.0} {tree:8.0} {tape:8.0}");
        }
    }
    {
        use parso_nix::grammar::nix::{self, token};
        let handle = Handle::build(&text::parser(nix::DSL).unwrap()).unwrap();
        let docs: Vec<String> = text_of(files("nix", ".nix")).into_iter().map(|(_, doc)| doc).collect();
        if !docs.is_empty() {
            let ours = rate(passes, &docs, &|doc| handle.lex(doc).map_or(0, |scan| scan.kinds.len()));
            let theirs = rate(passes, &docs, &|doc| token::structural_open(doc).map_or(0, |(scan, _)| scan.kinds.len()));
            let tree = rate(passes, &docs, &|doc| handle.parse(doc).map_or(0, |tree| tree.tape().len()));
            let typed = rate(passes, &docs, &|doc| usize::from(nix::grammar::ast::parse(doc).is_ok()));
            println!("{:20} {ours:7.0} {theirs:8.0} {tree:8.0} {typed:8.0}", format!("nix, {} files", docs.len()));
        }
    }
}
