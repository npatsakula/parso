//! The classify kernel (feature `simd`) — the simdjson stage-1 shape
//! the mask tier walks. The run-scan kernel that used to live here
//! moved to [`crate::scan`] (`class_run_end`) when the scan
//! primitives became their own always-compiled stratum.
//!
//! Everything here is safe — that is the point of the dependency
//! choice (`fearless_simd`, v1.x, stable, `#![forbid(unsafe_code)]`
//! holds on our side of it).

use fearless_simd::{dispatch, Level, Simd, SimdBase, SimdMask};
use std::sync::OnceLock;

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
