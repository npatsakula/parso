//! Times every surface on every document; one line per pair, for floor.py.
//! usage: `floor CORPORA_DIR [INPUT_OFFSET] [PASSES]`
use parso_plan_lab::{corpora, median, surfaces, Placed, MANIFEST};
use std::time::Instant;
fn main() {
    let mut a = std::env::args().skip(1);
    let dir = a.next().expect("corpora directory");
    let offset: usize = a.next().map_or(0, |v| v.parse().unwrap());
    let passes: usize = a.next().map_or(101, |v| v.parse().unwrap());
    let docs: Vec<_> = corpora(dir.as_ref(), MANIFEST).into_iter().map(|d| {
        let p = Placed::new(&d.text, offset);
        (d, p)
    }).collect();
    for (d, p) in &docs {
        for s in surfaces(&d.grammar) {
            let text = p.text();
            if (s.count)(text).is_none() {
                println!("{}\t{}\t{}\trejected", d.grammar, d.name, s.name);
                continue;
            }
            let mut t = Vec::with_capacity(passes);
            for _ in 0..passes {
                let t0 = Instant::now();
                std::hint::black_box((s.count)(std::hint::black_box(text)));
                t.push(t0.elapsed().as_secs_f64() * 1e6);
            }
            println!("{}\t{}\t{}\t{:.2}", d.grammar, d.name, s.name, median(t));
        }
    }
}
