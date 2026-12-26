//! The SIMD run-scan kernel (feature `simd`, off by default).
//!
//! The calibration oracle (docs/middle-end.md) put the remaining scan
//! headroom in the negated-class run — XML's `Word`, ten ASCII exits,
//! walked today one byte per table load. This module is the
//! compare-OR kernel: a native-width chunk is equality-tested against
//! every exit byte at once (one `pcmpeqb` per exit, masks folded to
//! one bitmask), the first set bit is the run's end. `dispatch!`
//! multiversions it; `Level::new()` is consulted per call, which is
//! the shape emitted code calls it in (once per token).
//!
//! Everything here is safe — that is the point of the dependency
//! choice (`fearless_simd`, v1.x, stable, `#![forbid(unsafe_code)]`
//! holds on our side of it).

use fearless_simd::{dispatch, Level, Simd, SimdBase, SimdMask};
use std::sync::OnceLock;

/// The detected level, resolved once — `Level::new()` is a cpuid
/// consultation, and the emitted code calls here once per token.
static LEVEL: OnceLock<Level> = OnceLock::new();

/// Whether the SIMD tier is compiled in (the emission reads the
/// feature at macro time through `CARGO_FEATURE_SIMD`; this const is
/// for runtime branches such as future engine use).
pub const SIMD: bool = cfg!(feature = "simd");

/// The most exit bytes one kernel call handles — the compare-OR shape
/// costs one vector compare per exit, so the cap is a cost bound, not
/// a correctness cliff (the scalar walk takes the residue).
pub const MAX_EXITS: usize = 16;

/// Index of the first byte at or after `from` that ends the run:
/// one of `exits`, or any byte ≥ 0x80 when `!high_continues`.
/// Returns `bytes.len()` when the run reaches the end of input.
/// Exits beyond [`MAX_EXITS`] are ignored — callers bake the set.
pub fn class_run_end(
    bytes: &[u8],
    from: usize,
    exits: &[u8],
    high_continues: bool,
) -> usize {
    debug_assert!(exits.len() <= MAX_EXITS);
    let level = *LEVEL.get_or_init(Level::new);
    dispatch!(level, simd => run_end(simd, bytes, from, exits, high_continues))
}

/// The kernel, generic over the SIMD token (`#[inline(always)]` —
/// the attribute crate is deliberately not a dependency; the manual
/// inlining guide's shape).
#[inline(always)]
fn run_end<S: Simd>(
    simd: S,
    bytes: &[u8],
    from: usize,
    exits: &[u8],
    high_continues: bool,
) -> usize {
    let width = S::u8s::LEN;
    let mut i = from;
    while i + width <= bytes.len() {
        let chunk = S::u8s::from_slice(simd, &bytes[i..i + width]);
        let mut hit = 0u64;
        for &e in exits {
            hit |= chunk.simd_eq(S::u8s::splat(simd, e)).to_bitmask();
        }
        if !high_continues {
            hit |= chunk
                .simd_ge(S::u8s::splat(simd, 0x80))
                .to_bitmask();
        }
        if hit != 0 {
            return i + hit.trailing_zeros() as usize;
        }
        i += width;
    }
    // Tail: scalar, at most `width - 1` bytes.
    while i < bytes.len() {
        let b = bytes[i];
        if exits.contains(&b) || (!high_continues && b >= 0x80) {
            return i;
        }
        i += 1;
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXITS: &[u8] = b"<>&/='\"\t\n\r ";

    #[test]
    fn finds_every_exit_shape() {
        // Exits at chunk boundaries, mid-chunk, and in the tail.
        for pos in [0usize, 1, 15, 16, 17, 31, 32, 33, 47, 63, 64] {
            let mut v = vec![b'x'; pos];
            v.push(b'<');
            v.extend(std::iter::repeat(b'y').take(70));
            assert_eq!(
                class_run_end(&v, 0, EXITS, true),
                pos,
                "exit at {pos}"
            );
        }
    }

    #[test]
    fn high_bytes_follow_the_flag() {
        let v: Vec<u8> = vec![b'a', 0xC3, 0xA9, b'b']; // é mid-run
        assert_eq!(class_run_end(&v, 0, EXITS, true), 4);
        assert_eq!(class_run_end(&v, 0, EXITS, false), 1);
    }

    #[test]
    fn empty_and_full_runs() {
        assert_eq!(class_run_end(&[], 0, EXITS, true), 0);
        let v = vec![b'z'; 100];
        assert_eq!(class_run_end(&v, 0, EXITS, true), 100);
        assert_eq!(class_run_end(&v, 37, EXITS, true), 100);
    }
}

// ---------------------------------------------------------------------
// The classify kernel (the simdjson stage-1 shape): every byte of a
// chunk classified in parallel against a structural set, a quote, and
// an escape mark — three u64 bitmasks per chunk, lane 0 = LSB. The
// in-string mask (quote parity) is NOT computed here: parity is
// prefix-xor on the scalar bitmask, simdjson's own non-clmul
// fallback, so no carry-less multiply is ever needed.

/// One chunk's classification: `structural` bits mark the structural
/// set (`{`, `}`, …), `quote` the quote byte, `escape` the escape
/// mark. Bits above `len` are clear. `len < width` only for the
/// final chunk (the scalar tail).
#[derive(Clone, Copy, Debug, Default)]
pub struct ClassifyChunk {
    pub structural: u64,
    pub quote: u64,
    pub escape: u64,
    pub len: usize,
}

/// The detected level, resolved once for the classify kernel too.
static CLASSIFY_LEVEL: OnceLock<Level> = OnceLock::new();

/// Classifies every byte: `structural_set` members, the quote byte,
/// and the escape mark — one [`ClassifyChunk`] per native-width chunk
/// (the tail bytewise). Uniform engagement by construction: every
/// chunk is fully classified, no run-length sensitivity (the R7
/// kernel's failure mode does not apply).
pub fn classify_sets(
    bytes: &[u8],
    structural_set: &[u8],
    quote: u8,
    escape: u8,
) -> Vec<ClassifyChunk> {
    let level = *CLASSIFY_LEVEL.get_or_init(Level::new);
    dispatch!(level, simd =>
        classify_sets_impl(simd, bytes, structural_set, quote, escape)
    )
}

#[inline(always)]
fn classify_sets_impl<S: Simd>(
    simd: S,
    bytes: &[u8],
    structural_set: &[u8],
    quote: u8,
    escape: u8,
) -> Vec<ClassifyChunk> {
    let width = S::u8s::LEN;
    let mut out = Vec::with_capacity(bytes.len() / width + 1);
    let mut i = 0usize;
    while i + width <= bytes.len() {
        let chunk = S::u8s::from_slice(simd, &bytes[i..i + width]);
        let mut structural = 0u64;
        for &c in structural_set {
            structural |= chunk.simd_eq(S::u8s::splat(simd, c)).to_bitmask();
        }
        let q = chunk.simd_eq(S::u8s::splat(simd, quote)).to_bitmask();
        let e = chunk.simd_eq(S::u8s::splat(simd, escape)).to_bitmask();
        out.push(ClassifyChunk {
            structural,
            quote: q,
            escape: e,
            len: width,
        });
        i += width;
    }
    // The tail, bytewise.
    let mut tail = ClassifyChunk { len: bytes.len() - i, ..Default::default() };
    for (k, &b) in bytes[i..].iter().enumerate() {
        if structural_set.contains(&b) {
            tail.structural |= 1 << k;
        }
        if b == quote {
            tail.quote |= 1 << k;
        }
        if b == escape {
            tail.escape |= 1 << k;
        }
    }
    out.push(tail);
    out
}

#[cfg(test)]
mod classify_tests {
    use super::*;

    const STRUCT: &[u8] = b"{}[],:";

    #[test]
    fn marks_every_shape() {
        let doc = br#"{"a":[1,2],"b":null}"#;
        let chunks = classify_sets(doc, STRUCT, b'"', b'\\');
        // flatten into a bytewise view
        let mut structural = vec![false; doc.len()];
        let mut quotes = vec![false; doc.len()];
        let mut escapes = vec![false; doc.len()];
        let mut off = 0;
        for c in &chunks {
            for k in 0..c.len {
                structural[off + k] = c.structural >> k & 1 == 1;
                quotes[off + k] = c.quote >> k & 1 == 1;
                escapes[off + k] = c.escape >> k & 1 == 1;
            }
            off += c.len;
        }
        assert_eq!(off, doc.len());
        for (i, &b) in doc.iter().enumerate() {
            assert_eq!(structural[i], b"{}[],:".contains(&b), "{i} {b}");
            assert_eq!(quotes[i], b == b'"', "{i}");
            assert_eq!(escapes[i], b == b'\\', "{i}");
        }
    }

    #[test]
    fn tail_marks_and_escaped_quotes() {
        // shorter than a chunk, with an escaped quote inside a string
        let doc = br#""a\"b""#;
        let c = classify_sets(doc, STRUCT, b'"', b'\\');
        let all: Vec<_> = c.iter().flat_map(|c| {
            (0..c.len).map(move |k| (
                c.structural >> k & 1, c.quote >> k & 1, c.escape >> k & 1,
            ))
        }).collect();
        let expect: Vec<_> = doc.iter().map(|&b| (
            (b"{}[],:".contains(&b)) as u64, (b == b'"') as u64, (b == b'\\') as u64,
        )).collect();
        assert_eq!(all, expect);
    }
}
