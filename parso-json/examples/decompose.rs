//! Deterministic cost decomposition of the typed parse: times each
//! component standalone over the same document, same iteration count.
use std::time::Instant;

fn main() {
    use serde::Deserialize;

    #[derive(Deserialize)]
    #[allow(dead_code)] // the point is the parse, not the fields
    struct Entry {
        id: u64,
        name: String,
        tags: Vec<String>,
        active: bool,
        score: f64,
    }

    let mut doc = String::from("[");
    for i in 0..10_000 {
        if i > 0 {
            doc.push(',');
        }
        doc.push_str(&format!(
            r#"{{"id": {i}, "name": "user{i}", "tags": ["a{i}", "b", "c"], "active": true, "score": {i}.25}}"#
        ));
    }
    doc.push(']');
    println!("doc: {} bytes", doc.len());

    let json = parso_json::Json::new();
    let iters = 200;

    // Warm everything.
    for _ in 0..5 {
        std::hint::black_box(json.parse::<Vec<Entry>>(&doc).unwrap());
    }

    let full = time(iters, || json.parse::<Vec<Entry>>(&doc).unwrap().len());
    let value = time(iters, || json.parse::<serde_json::Value>(&doc).unwrap().to_string().len());
    let byte_lexer = parso_core::ir::LexIr::of_text(&parso_json::grammar::jsontoken::lexer()).unwrap();
    let lex = time(iters, || byte_lexer.spans(&doc).unwrap().len());

    let spans = byte_lexer.spans(&doc).unwrap();
    // Kinds: 0 string, 1 number.
    let strings: Vec<(usize, usize)> = spans
        .iter()
        .filter(|s| s.kind == 0)
        .map(|s| (s.start, s.len))
        .collect();
    let numbers: Vec<(usize, usize)> = spans
        .iter()
        .filter(|s| s.kind == 1)
        .map(|s| (s.start, s.len))
        .collect();
    println!("tokens: {} ({} strings, {} numbers)", spans.len(), strings.len(), numbers.len());

    let unescape = time(iters, || {
        strings
            .iter()
            .filter(|(s, l)| !doc[*s..*s + *l].contains('\\'))
            .count()
    });
    let number_parse = time(iters, || {
        numbers
            .iter()
            .filter(|(s, l)| {
                let raw = &doc[*s..*s + *l];
                if raw.contains('.') || raw.contains('e') || raw.contains('E') {
                    raw.parse::<f64>().is_ok()
                } else {
                    raw.parse::<u64>().is_ok()
                }
            })
            .count()
    });
    // String allocation proxy: build every string the typed target owns.
    let string_allocs = time(iters, || {
        strings
            .iter()
            .map(|(s, l)| doc[*s + 1..*s + *l - 1].to_string())
            .collect::<Vec<_>>()
            .len()
    });

    println!("full typed parse    {:>8.3} ms", full * 1000.0);
    println!("  lex only          {:>8.3} ms", lex * 1000.0);
    println!("  walk+construct    {:>8.3} ms  (full − lex)", (full - lex) * 1000.0);
    println!("parse to Value      {:>8.3} ms  (typed + Value-tree delta)", value * 1000.0);
    println!("components of walk (standalone):");
    println!("  string allocs     {:>8.3} ms", string_allocs * 1000.0);
    println!("  unescape checks   {:>8.3} ms", unescape * 1000.0);
    println!("  number parses     {:>8.3} ms", number_parse * 1000.0);
}

fn time(iters: usize, mut f: impl FnMut() -> usize) -> f64 {
    let t = Instant::now();
    for _ in 0..iters {
        std::hint::black_box(f());
    }
    t.elapsed().as_secs_f64() / iters as f64
}
