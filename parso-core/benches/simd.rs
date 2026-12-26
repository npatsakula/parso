//! The R7 microbench — the gate before any emission wiring: the
//! kernel must beat the per-byte class walk on the IDEAL input (one
//! maximal run, zero engagement, minimal tail) before it earns a call
//! site. E1/E2 discipline: ideal-input throughput first, real
//! documents only after the shape proves itself.

use criterion::black_box;
use criterion::criterion_group;
use criterion::criterion_main;
use criterion::Criterion;

/// XML `Word`'s ten exits.
const EXITS: &[u8] = b"<>&/='\"\t\n\r ";

/// One ideal run: 1 MiB of word bytes, one exit at the end.
fn ideal_run() -> Vec<u8> {
    let mut v = Vec::with_capacity(1 << 20);
    let mut i = 0usize;
    while v.len() < (1 << 20) {
        v.push(b'a' + (i % 26) as u8);
        i += 1;
    }
    v.push(b'<');
    v
}

/// The per-byte table walk — the group emission's shape today.
#[inline(always)]
fn table_walk(bytes: &[u8], table: &[bool; 256]) -> usize {
    let mut i = 0;
    while i < bytes.len() && table[bytes[i] as usize] {
        i += 1;
    }
    i
}

/// The std-only autovec candidate (7b): `chunks_exact` + `contains`
/// per exit. Cheap experiment; the needle-cap lesson predicts a park.
#[inline(always)]
fn autovec_contains(bytes: &[u8]) -> usize {
    const W: usize = 32;
    let mut i = 0;
    'outer: while i + W <= bytes.len() {
        let chunk = &bytes[i..i + W];
        for &e in EXITS {
            if chunk.contains(&e) {
                break 'outer;
            }
        }
        i += W;
    }
    while i < bytes.len() && !EXITS.contains(&bytes[i]) {
        i += 1;
    }
    i
}

fn bench_simd(c: &mut Criterion) {
    let run = ideal_run();
    let mut table = [false; 256];
    for &e in EXITS {
        table[e as usize] = false;
    }
    for b in 0..256u32 {
        table[b as usize] = !EXITS.contains(&(b as u8));
    }

    // Correctness first: all variants must agree on the ideal run.
    let expect = run.len() - 1;
    assert_eq!(table_walk(&run, &table), expect);
    assert_eq!(autovec_contains(&run), expect);
    assert_eq!(
        parso_core::scan::class_run_end(&run, 0, &table, EXITS, true),
        expect
    );

    let mut g = c.benchmark_group("run-scan");
    g.throughput(criterion::Throughput::Bytes(run.len() as u64));
    g.bench_function("table", |b| {
        b.iter(|| table_walk(black_box(&run), black_box(&table)))
    });
    g.bench_function("autovec-contains", |b| {
        b.iter(|| autovec_contains(black_box(&run)))
    });
    g.bench_function("simd-compare-or", |b| {
        b.iter(|| {
            parso_core::scan::class_run_end(
                black_box(&run),
                0,
                black_box(&table),
                black_box(EXITS),
                true,
            )
        })
    });
    // The classify kernel on json-shaped inputs: the bench document's
    // shape (boundary-dense, escape-free) and an escape-heavy twin.
    let json_doc: Vec<u8> = {
        let mut v = Vec::new();
        for i in 0..6000 {
            v.extend_from_slice(
                format!(
                    r#"{{"id": {i}, "name": "user{i}", "tags": ["a{i}", "b", "c"], "active": true, "score": {i}.25}},"#
                )
                .as_bytes(),
            );
        }
        v
    };
    let esc_doc: Vec<u8> = {
        let mut v = Vec::new();
        for i in 0..6000 {
            v.extend_from_slice(
                format!(
                    r#"{{"id": {i}, "name": "user\u00e9{i}\n\t", "x": "a\"b"}}"#
                )
                .as_bytes(),
            );
        }
        v
    };
    const STRUCT: &[u8] = b"{}[],:";
    g.throughput(criterion::Throughput::Bytes(json_doc.len() as u64));
    g.bench_function("classify-json", |b| {
        b.iter(|| {
            parso_core::simd::classify_sets(
                black_box(&json_doc),
                black_box(STRUCT),
                b'"',
                b'\\',
            )
            .len()
        })
    });
    g.throughput(criterion::Throughput::Bytes(esc_doc.len() as u64));
    g.bench_function("classify-escapes", |b| {
        b.iter(|| {
            parso_core::simd::classify_sets(
                black_box(&esc_doc),
                black_box(STRUCT),
                b'"',
                b'\\',
            )
            .len()
        })
    });
    g.finish();
}

criterion_group!(benches, bench_simd);
criterion_main!(benches);
