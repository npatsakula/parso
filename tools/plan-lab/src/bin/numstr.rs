//! Where the typed JSON read's time goes on numbers and on escaped strings: the
//! conversions alone, over texts already found, in nanoseconds each. Prints, per
//! document, how many floats and strings it has and what each way of converting costs.
//!
//! usage: `numstr CORPORA [PASSES]`
use std::hint::black_box;
use std::time::Instant;

/// The number texts and the string bodies of a document, by a scan that knows only
/// quotes and backslashes; the documents here are well formed.
fn pieces(text: &str) -> (Vec<&str>, Vec<&str>) {
    let b = text.as_bytes();
    let (mut nums, mut strs) = (Vec::new(), Vec::new());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' => {
                let s = i + 1;
                i = s;
                while b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                strs.push(&text[s..i]);
                i += 1;
            }
            b'-' | b'0'..=b'9' => {
                let s = i;
                while i < b.len() && matches!(b[i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                    i += 1;
                }
                nums.push(&text[s..i]);
            }
            _ => i += 1,
        }
    }
    (nums, strs)
}

/// Best of `passes` runs, nanoseconds per item.
fn time(passes: usize, items: usize, mut f: impl FnMut()) -> f64 {
    let mut best = f64::MAX;
    for _ in 0..passes {
        let t = Instant::now();
        f();
        best = best.min(t.elapsed().as_nanos() as f64);
    }
    best / items.max(1) as f64
}

fn main() {
    let dir = std::env::args().nth(1).expect("corpora directory");
    let passes: usize = std::env::args().nth(2).map_or(25, |p| p.parse().expect("passes"));
    // The first figures of a run were low until the core had work behind it.
    let warm = Instant::now();
    while warm.elapsed().as_millis() < 300 {
        black_box((0..10_000u64).map(|x| black_box(x) * 3).sum::<u64>());
    }
    for name in ["canada", "numbers", "mesh", "mesh.pretty", "twitter", "twitterescaped", "citm_catalog", "random"] {
        let text = std::fs::read_to_string(format!("{dir}/json/{name}.json")).expect("the document");
        let (nums, strs) = pieces(&text);
        let floats: Vec<&str> = nums.iter().copied().filter(|n| n.bytes().any(|c| matches!(c, b'.' | b'e' | b'E'))).collect();
        let ints: Vec<&str> = nums.iter().copied().filter(|n| !n.bytes().any(|c| matches!(c, b'.' | b'e' | b'E' | b'-'))).collect();
        let escaped: Vec<&str> = strs.iter().copied().filter(|s| s.contains('\\')).collect();
        let plain: Vec<&str> = strs.iter().copied().filter(|s| !s.contains('\\')).collect();
        println!("{name}: {} bytes, {} floats, {} unsigned, {} strings plain ({} bytes), {} escaped ({} bytes)",
            text.len(), floats.len(), ints.len(), plain.len(), plain.iter().map(|s| s.len()).sum::<usize>(),
            escaped.len(), escaped.iter().map(|s| s.len()).sum::<usize>());
        if !floats.is_empty() {
            let std_ns = time(passes, floats.len(), || {
                let mut sum = 0.0f64;
                for f in &floats { sum += f.parse::<f64>().unwrap(); }
                black_box(sum);
            });
            let serde_ns = time(passes, floats.len(), || {
                let mut sum = 0.0f64;
                for f in &floats { sum += serde_json::from_str::<f64>(f).unwrap(); }
                black_box(sum);
            });
            let ours_ns = time(passes, floats.len(), || {
                let mut sum = 0.0f64;
                for f in &floats { sum += parso_json::__private::parse_f64(f).unwrap(); }
                black_box(sum);
            });
            let ff_ns = time(passes, floats.len(), || {
                let mut sum = 0.0f64;
                for f in &floats { sum += fast_float2::parse::<f64, _>(f).unwrap(); }
                black_box(sum);
            });
            let lex_ns = time(passes, floats.len(), || {
                let mut sum = 0.0f64;
                for f in &floats { sum += lexical_core::parse::<f64>(f.as_bytes()).unwrap(); }
                black_box(sum);
            });
            println!("  float  std parse {std_ns:6.2} ns   parse_f64 {ours_ns:6.2} ns   serde_json {serde_ns:6.2} ns   fast-float2 {ff_ns:6.2} ns   lexical-core {lex_ns:6.2} ns");
        }
        if !ints.is_empty() {
            let std_ns = time(passes, ints.len(), || {
                let mut sum = 0u64;
                for f in &ints { sum = sum.wrapping_add(f.parse::<u64>().unwrap()); }
                black_box(sum);
            });
            println!("  u64    std parse {std_ns:6.2} ns");
        }
        if !escaped.is_empty() {
            let bytes: usize = escaped.iter().map(|s| s.len()).sum();
            let ours = time(passes, bytes, || {
                for s in &escaped { black_box(parso_json::__private::unescape(s).unwrap()); }
            });
            let quoted: Vec<String> = escaped.iter().map(|s| format!("\"{s}\"")).collect();
            let serde = time(passes, bytes, || {
                for s in &quoted { black_box(serde_json::from_str::<String>(s).unwrap()); }
            });
            println!("  escaped strings, ns a byte: parso {ours:6.3}   serde_json {serde:6.3}");
        }
        if !plain.is_empty() {
            let bytes: usize = plain.iter().map(|s| s.len()).sum();
            let ours = time(passes, plain.len(), || {
                for s in &plain { black_box(parso_json::__private::unescape(s).unwrap().into_owned()); }
            });
            let copy = time(passes, plain.len(), || {
                for s in &plain { black_box(s.to_string()); }
            });
            println!("  plain strings ({:.1} bytes each), ns a string: parso unescape+own {ours:6.2}   to_string alone {copy:6.2}", bytes as f64 / plain.len() as f64);
        }
    }
}
