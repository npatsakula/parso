//! A tree for JSON with no reader written: the grammar below with `ast;`, and
//! what building its typed tree costs beside the generic boxed one, the hand
//! DOM and serde_json's.
//!
//! The stages nest: `scan` finds tokens, `tape` adds the LR parse to a reduce
//! tape, and then either `fold`, the typed tree folded from that tape, or
//! `boxed`, `Tree::fold` and `Tree::to_ast`. `typed` is `ast::parse_tokens`,
//! what a caller asks for: the tree built in one pass over the kinds with no
//! tape, this grammar being decided by one token throughout, and the same tree
//! as `fold`'s, which is checked before anything is timed. `dom` is parso-json's hand reader into
//! `Value` and `serde` is `serde_json::Value`; both decode strings, which a
//! tree of token texts doesn't, so they do more.
//!
//! Rows are `document stage MB/s`, which is what `ab.py --bin tree` reads.
//!
//! usage: `tree CORPORA_DIR [PASSES]`
use parso_core::tape::Tree;
use parso_macros::{grammar, lexer};
use parso_plan_lab::{corpora, median, MANIFEST};
use std::hint::black_box;
use std::time::Instant;

lexer! {
    JTok {
        ws     = [' ' '\t' '\n' '\r'];
        Str    = '"' ( [^'"' '\\' '\u{0}'..='\u{1f}'] | '\\' ['"' '\\' '/' 'b' 'f' 'n' 'r' 't'] | '\\' 'u' ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] ['0'..='9' 'a'..='f' 'A'..='F'] )* '"';
        Num    = '-'? ('0' | ['1'..='9'] ['0'..='9']*) ('.' ['0'..='9']+)? (('e' | 'E') ('+' | '-')? ['0'..='9']+)?;
        LBrace = "{";
        RBrace = "}";
        LBracket = "[";
        RBracket = "]";
        Comma  = ",";
        Colon  = ":";
        True   = "true";
        False  = "false";
        Null   = "null";
    }
}

grammar! {
    json {
        tokens jtok;
        start value;
        terminal '{' = LBrace;
        terminal '}' = RBrace;
        terminal '[' = LBracket;
        terminal ']' = RBracket;
        terminal ',' = Comma;
        terminal ':' = Colon;
        terminal 't' = True;
        terminal 'f' = False;
        terminal 'n' = Null;
        ast;
        rule value {
            '{' sep(pair, ',') '}' = "object",
            '[' sep(value, ',') ']' = "array",
            Str = "string",
            Num = "number",
            't' = "true",
            'f' = "false",
            'n' = "null",
        }
        rule pair {
            Str ':' value = "pair",
        }
    }
}

/// How many values a tree holds, so that two trees of one document can be seen to
/// be the same size without a common type.
fn count(v: &json::ast::Value<'_>) -> usize {
    use json::ast::{Pair, Value};
    match v {
        Value::Object(pairs) => 1 + pairs.iter().map(|Pair::Pair(_, v)| count(v)).sum::<usize>(),
        Value::Array(items) => 1 + items.iter().map(count).sum::<usize>(),
        _ => 1,
    }
}

fn count_serde(v: &serde_json::Value) -> usize {
    match v {
        serde_json::Value::Object(m) => 1 + m.values().map(count_serde).sum::<usize>(),
        serde_json::Value::Array(a) => 1 + a.iter().map(count_serde).sum::<usize>(),
        _ => 1,
    }
}

fn main() {
    let dir = std::path::PathBuf::from(std::env::args().nth(1).expect("corpora directory"));
    let passes: usize = std::env::args().nth(2).map_or(15, |p| p.parse().expect("passes"));
    let only = ["twitter.json", "citm_catalog.json", "canada.json", "numbers.json", "mesh.json", "github_events.json", "random.json"];
    let docs = corpora(&dir, MANIFEST);
    // The first rows read slow on a cold core, so half a second of the same work first.
    let warm = Instant::now();
    while warm.elapsed().as_millis() < 500 {
        for d in docs.iter().filter(|d| d.grammar == "json" && only.contains(&d.name.as_str())) {
            let s = jtok::structural(&d.text).expect("lexes");
            black_box(json::ast::parse_tokens(&d.text, &s.spans, &s.kinds).expect("parses"));
        }
    }
    println!("{:<28}{:<14}{:>8}", "document", "stage", "MB/s");
    for d in docs {
        if d.grammar != "json" || !only.contains(&d.name.as_str()) {
            continue;
        }
        let text = d.text.as_str();
        // The same document through each, first: the typed tree's leaves are the
        // tokens, and it holds as many values as serde_json's.
        let scan = jtok::structural(text).expect("lexes");
        let tree = json::ast::parse_tokens(text, &scan.spans, &scan.kinds).expect("parses");
        let mut leaves = 0usize;
        json::ast::leaves(&tree, &mut |_| leaves += 1);
        assert_eq!(leaves, scan.kinds.len(), "{}", d.name);
        assert_eq!(count(&tree), count_serde(&serde_json::from_str(text).expect("json")), "{}", d.name);
        let mut tape = Vec::new();
        json::parse_kinds(&scan.kinds, &mut tape).expect("parses");
        assert!(tree == json::ast::fold(text, &scan.spans, &tape), "{}: one pass and the fold differ", d.name);
        drop(tree);

        let time = |f: &mut dyn FnMut()| {
            let t: Vec<f64> = (0..passes)
                .map(|_| {
                    let t0 = Instant::now();
                    f();
                    t0.elapsed().as_secs_f64()
                })
                .collect();
            text.len() as f64 / median(t) / 1e6
        };
        let shapes = json::rule_shapes();
        let row = [
            time(&mut || {
                black_box(jtok::structural(black_box(text)).unwrap());
            }),
            time(&mut || {
                let s = jtok::structural(black_box(text)).unwrap();
                let mut tape = Vec::new();
                json::parse_kinds(&s.kinds, &mut tape).unwrap();
                black_box(tape);
            }),
            time(&mut || {
                let s = jtok::structural(black_box(text)).unwrap();
                black_box(json::ast::parse_tokens(text, &s.spans, &s.kinds).unwrap());
            }),
            time(&mut || {
                let s = jtok::structural(black_box(text)).unwrap();
                let mut tape = Vec::new();
                json::parse_kinds(&s.kinds, &mut tape).unwrap();
                black_box(json::ast::fold(text, &s.spans, &tape));
            }),
            time(&mut || {
                let s = jtok::structural(black_box(text)).unwrap();
                let mut tape = Vec::new();
                json::parse_kinds(&s.kinds, &mut tape).unwrap();
                let mut tree = Tree::new();
                tree.fold(&shapes, &tape);
                black_box(tree.to_ast(&shapes, |t| {
                    let (a, b) = s.spans[t as usize];
                    &text[a as usize..b as usize]
                }));
            }),
            time(&mut || {
                black_box(parso_json::read::<parso_json::Value>(black_box(text)).unwrap());
            }),
            time(&mut || {
                black_box(serde_json::from_str::<serde_json::Value>(black_box(text)).unwrap());
            }),
        ];
        for (stage, mbs) in ["scan", "tape", "typed", "fold", "boxed", "dom", "serde"].iter().zip(row) {
            println!("{:<28}{:<14}{:8.0}", d.name, stage, mbs);
        }
    }
}
