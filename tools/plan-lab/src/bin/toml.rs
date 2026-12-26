//! What a TOML document costs to read and to write, beside the `toml` crate
//! on the same document into the same type. The documents: this workspace's
//! own `Cargo.lock`, and the JSON corpus's objects written as TOML.
//!
//! Rows, per document: `scan`, its tokens; `tree`, the grammar's tree of them;
//! `parse`, the document put together;
//! `typed`, a struct read, and `toml-typed` the same by `serde`; `dom`, a tree
//! of any value, and `toml-dom` theirs; `write` and `toml-write`, the struct
//! written back.
//!
//! Figures are instructions a byte and cycles a byte, the least of the passes,
//! the cycles of the passes a performance core did all of (`typed` has the
//! same columns under `LAB_INS`), then MB/s by the least time.
//!
//! usage: `toml CORPORA_DIR [PASSES]`
use parso_plan_lab::docs::*;
use parso_plan_lab::{counters, toml_of};
use std::hint::black_box;
use std::time::Instant;

fn row(doc: &str, stage: &str, size: usize, passes: usize, mut f: impl FnMut()) {
    if let Ok(only) = std::env::var("LAB_ONLY") && only != format!("{doc}/{stage}") {
        return;
    }
    let runs: Vec<([u64; 4], f64)> = (0..passes)
        .map(|_| {
            let (before, t0) = (counters::retired(), Instant::now());
            f();
            let (seconds, after) = (t0.elapsed().as_secs_f64(), counters::retired());
            (std::array::from_fn(|i| after[i] - before[i]), seconds)
        })
        .collect();
    let a_byte = |n: u64| n as f64 / size as f64;
    let instructions = a_byte(runs.iter().map(|(r, _)| r[0]).min().expect("a run"));
    let on_p = runs.iter().filter(|(r, _)| r[2] as f64 >= 0.999 * r[0] as f64).map(|(r, _)| r[1]).min();
    let cycles = match on_p {
        Some(cycles) => format!("{:8.2}  ", a_byte(cycles)),
        None => format!("{:8.2} E", a_byte(runs.iter().map(|(r, _)| r[1]).min().expect("a run"))),
    };
    let fastest = runs.iter().map(|(_, s)| *s).fold(f64::INFINITY, f64::min);
    println!("{doc:<20} {stage:<12} {instructions:8.2} {cycles} {:8.0}", size as f64 / fastest / 1e6);
}

fn rows<T>(name: &str, text: &str, passes: usize)
where
    T: for<'t> parso_toml::Read<'t, parso_toml::Toml> + parso_toml::Write<parso_toml::Toml> + serde::Serialize + for<'de> serde::Deserialize<'de> + PartialEq + std::fmt::Debug,
{
    let ours = parso_toml::read::<T>(text).unwrap_or_else(|e| panic!("{name} parso: {e}"));
    let theirs = toml::from_str::<T>(text).unwrap_or_else(|e| panic!("{name} toml: {e}"));
    assert!(ours == theirs, "{name}: the two derives read different structs");
    let written = parso_toml::write(&ours).unwrap();
    assert!(parso_toml::read::<T>(&written).unwrap() == ours, "{name}: what is written does not read back");
    assert!(toml::from_str::<T>(&written).unwrap() == ours, "{name}: what is written is not read by `toml`");
    let n = text.len();
    row(name, "scan", n, passes, || {
        black_box(parso_toml::grammar::tomllex::structural(black_box(text)).unwrap());
    });
    row(name, "tree", n, passes, || {
        let scan = parso_toml::grammar::tomllex::structural(black_box(text)).unwrap();
        black_box(parso_toml::grammar::toml_grammar::ast::parse_tokens(text, &scan.spans, &scan.kinds).unwrap());
    });
    row(name, "parse", n, passes, || {
        black_box(parso_toml::Document::parse(black_box(text)).unwrap());
    });
    row(name, "typed", n, passes, || {
        black_box(parso_toml::read::<T>(black_box(text)).unwrap());
    });
    row(name, "toml-typed", n, passes, || {
        black_box(toml::from_str::<T>(black_box(text)).unwrap());
    });
    row(name, "dom", n, passes, || {
        let doc = parso_toml::Document::parse(black_box(text)).unwrap();
        black_box(doc.read::<parso_toml::Value>().unwrap());
    });
    row(name, "toml-dom", n, passes, || {
        black_box(toml::from_str::<toml::Table>(black_box(text)).unwrap());
    });
    row(name, "write", written.len(), passes, || {
        black_box(parso_toml::write(black_box(&ours)).unwrap());
    });
    let theirs_written = toml::to_string(&ours).unwrap();
    row(name, "toml-write", theirs_written.len(), passes, || {
        black_box(toml::to_string(black_box(&ours)).unwrap());
    });
}

fn main() {
    let mut args = std::env::args().skip(1);
    let dir = std::path::PathBuf::from(args.next().expect("corpora directory"));
    let passes: usize = args.next().map_or(9, |p| p.parse().expect("passes"));
    println!("{:<20} {:<12} {:>8} {:>8}   {:>8}", "document", "stage", "ins/B", "cyc/B", "MB/s");
    rows::<Lock>("Cargo.lock", &lock(), passes);
    let read = |n: &str| toml_of(&std::fs::read_to_string(dir.join("json").join(n)).unwrap());
    macro_rules! doc { ($t:ty, $n:literal) => { rows::<$t>(concat!($n, ".toml"), &read(concat!($n, ".json")), passes); }; }
    doc!(Twitter, "twitter");
    doc!(Citm, "citm_catalog");
    doc!(Canada, "canada");
    doc!(Mesh, "mesh");
    doc!(RandomDoc, "random");
}
